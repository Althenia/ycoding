#include "duckdb.h"
#include "duckdb/common/exception.hpp"
#include "duckdb/common/local_file_system.hpp"
#include "duckdb/common/virtual_file_system.hpp"
#include "duckdb/main/config.hpp"
#include <filesystem>
#include <limits>
#include <map>
#include <memory>
#include <mutex>
#include <vector>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#undef CreateDirectory
#undef MoveFile
#undef RemoveDirectory
#else
#include <sys/stat.h>
#include <sys/statvfs.h>
#endif

namespace {
namespace fs = std::filesystem;
using namespace duckdb;

using Observer = void (*)(uint64_t, uint64_t, uint8_t);

enum class StorageWrite : uint8_t { None, Database, Spill };

struct Footprint {
    uint64_t apparent = 0;
    uint64_t allocated = 0;
};

Footprint Measure(const fs::path &path) {
#ifdef _WIN32
    auto file = CreateFileW(path.c_str(), FILE_READ_ATTRIBUTES,
                            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                            OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        throw IOException("Cannot measure analytics file allocation");
    }
    FILE_STANDARD_INFO info {};
    const auto measured = GetFileInformationByHandleEx(file, FileStandardInfo, &info, sizeof(info));
    CloseHandle(file);
    if (!measured || info.EndOfFile.QuadPart < 0 || info.AllocationSize.QuadPart < 0) {
        throw IOException("Cannot measure analytics file allocation");
    }
    return {static_cast<uint64_t>(info.EndOfFile.QuadPart), static_cast<uint64_t>(info.AllocationSize.QuadPart)};
#else
    struct stat info {};
    if (lstat(path.c_str(), &info) != 0 || !S_ISREG(info.st_mode) || info.st_size < 0 || info.st_blocks < 0) {
        throw IOException("Cannot measure analytics file allocation");
    }
    return {static_cast<uint64_t>(info.st_size), static_cast<uint64_t>(info.st_blocks) * 512};
#endif
}

Footprint MeasureRoot(const fs::path &root) {
    Footprint total;
    std::error_code error;
    fs::recursive_directory_iterator it(root, error);
    if (error) {
        throw IOException("Cannot scan analytics derived store");
    }
    for (const fs::recursive_directory_iterator end; !error && it != end; it.increment(error)) {
        const auto kind = it->symlink_status(error);
        if (error) {
            throw IOException("Cannot inspect analytics store entry");
        }
        if (fs::is_regular_file(kind)) {
            const auto size = Measure(it->path());
            total.apparent += size.apparent;
            total.allocated += size.allocated;
        }
    }
    if (error) {
        throw IOException("Cannot scan analytics derived store");
    }
    return total;
}

struct Exhausted : IOException {
    Exhausted() : IOException("YCoding analytics storage budget exhausted") {}
};

uint64_t AllocationUnit(const fs::path &root) {
#ifdef _WIN32
    wchar_t volume[MAX_PATH + 1];
    DWORD sectors = 0, sector_bytes = 0, free = 0, total = 0;
    if (GetVolumePathNameW(root.c_str(), volume, MAX_PATH + 1) &&
        GetDiskFreeSpaceW(volume, &sectors, &sector_bytes, &free, &total) && sectors && sector_bytes) {
        return static_cast<uint64_t>(sectors) * sector_bytes;
    }
#else
    struct statvfs volume {};
    if (statvfs(root.c_str(), &volume) == 0 && volume.f_frsize) {
        return volume.f_frsize;
    }
#endif
    throw IOException("Cannot determine analytics volume allocation unit");
}

struct OpenFileCharge {
    fs::path path;
    Footprint footprint;
    uint64_t pending = 0;
    bool detached = false;
};

struct Ledger {
    Ledger(fs::path root, uint64_t limit, Observer observer)
        : root(std::move(root)), limit(limit), unit(AllocationUnit(this->root)), observer(observer) {}
    const fs::path root;
    const uint64_t limit;
    const uint64_t unit;
    const Observer observer;
    std::mutex mutex;
    std::map<fs::path, std::shared_ptr<OpenFileCharge>> files;
    std::vector<std::weak_ptr<OpenFileCharge>> detached;

    static bool Inside(const fs::path &base, const fs::path &path) {
        auto cursor = path.begin();
        for (const auto &part : base) {
            if (cursor == path.end() || *cursor++ != part) {
                return false;
            }
        }
        return cursor != path.end();
    }

    fs::path Owned(const string &name) const {
        auto path = fs::u8path(name).lexically_normal();
        if (!Inside(root, path)) {
            throw IOException("Analytics file mutation outside the derived store");
        }
        auto prefix = path;
        while (prefix != root) {
            std::error_code error;
            const auto status = fs::symlink_status(prefix, error);
            if (fs::is_symlink(status) || (error && error != std::errc::no_such_file_or_directory)) {
                throw IOException("Invalid analytics file path");
            }
            prefix = prefix.parent_path();
        }
        return path;
    }

    uint64_t Round(uint64_t bytes) const {
        const auto residue = bytes % unit;
        const auto padding = residue ? unit - residue : 0;
        if (bytes > std::numeric_limits<uint64_t>::max() - padding) {
            throw Exhausted();
        }
        return bytes + padding;
    }

    uint64_t Charge(Footprint size, uint64_t pending = 0) const {
        return MaxValue(Round(size.apparent), MaxValue(size.allocated, pending));
    }

    void Reserve(uint64_t growth) {
        if (growth > limit) {
            throw Exhausted();
        }
        uint64_t remaining = limit - growth;
        const auto consume = [&](uint64_t bytes) {
            if (bytes > remaining) {
                throw Exhausted();
            }
            remaining -= bytes;
        };
        std::error_code error;
        fs::recursive_directory_iterator it(root, error);
        if (error) {
            throw IOException("Cannot scan analytics derived store");
        }
        for (const fs::recursive_directory_iterator end; !error && it != end; it.increment(error)) {
            const auto kind = it->symlink_status(error);
            if (error) {
                throw IOException("Cannot inspect analytics store entry");
            }
            if (fs::is_directory(kind)) {
                continue;
            }
            if (!fs::is_regular_file(kind)) {
                throw IOException("Invalid entry in analytics derived store");
            }
            const auto links = fs::hard_link_count(it->path(), error);
            if (error || links != 1) {
                throw IOException("Invalid entry in analytics derived store");
            }
            const auto file = files.find(it->path());
            consume(Charge(Measure(it->path()), file == files.end() ? 0 : file->second->pending));
        }
        if (error) {
            throw IOException("Cannot scan analytics derived store");
        }
        for (auto it = detached.begin(); it != detached.end();) {
            if (auto charge = it->lock()) {
                consume(Charge(charge->footprint, charge->pending));
                ++it;
            } else {
                it = detached.erase(it);
            }
        }
    }

    void Observe(StorageWrite write = StorageWrite::None) {
        if (!observer) {
            return;
        }
        auto total = MeasureRoot(root);
        for (const auto &entry : detached) {
            if (auto charge = entry.lock()) {
                total.apparent += charge->footprint.apparent;
                total.allocated += MaxValue(charge->footprint.allocated, charge->pending);
            }
        }
        observer(total.apparent, total.allocated, static_cast<uint8_t>(write));
    }

    std::shared_ptr<OpenFileCharge> Track(const fs::path &path) {
        for (auto it = files.begin(); it != files.end();) {
            const auto unused = it->second.use_count() == 1;
            std::error_code error;
            it = unused && (!it->second->pending || (!fs::exists(it->first, error) && !error)) ? files.erase(it) : std::next(it);
        }
        const auto entry = files.find(path);
        if (entry != files.end()) {
            return entry->second;
        }
        auto charge = std::make_shared<OpenFileCharge>();
        charge->path = path;
        return files.emplace(path, std::move(charge)).first->second;
    }

    std::shared_ptr<OpenFileCharge> PrepareDetach(const fs::path &path) {
        auto entry = files.find(path);
        if (entry != files.end() && entry->second.use_count() > 1) {
            detached.reserve(detached.size() + 1);
            entry->second->footprint = Measure(path);
            return entry->second;
        }
        return nullptr;
    }

    void Detach(const fs::path &path, const std::shared_ptr<OpenFileCharge> &charge) {
        files.erase(path);
        if (charge) {
            detached.emplace_back(charge);
            charge->detached = true;
        }
    }
};

std::shared_ptr<Ledger> GetLedger(const char *root, uint64_t limit, Observer observer) {
    static std::mutex mutex;
    static std::map<fs::path, std::weak_ptr<Ledger>> ledgers;
    std::error_code error;
    auto path = fs::canonical(fs::u8path(root), error);
    if (error) {
        throw IOException("Cannot resolve analytics derived store path");
    }
    std::lock_guard<std::mutex> lock(mutex);
    for (auto it = ledgers.begin(); it != ledgers.end();) {
        if (it->second.expired()) {
            it = ledgers.erase(it);
        } else {
            ++it;
        }
    }
    auto &entry = ledgers[path];
    auto ledger = entry.lock();
    if (!ledger) {
        ledger = std::make_shared<Ledger>(path, limit, observer);
        entry = ledger;
    } else if (ledger->limit != limit) {
        throw IOException("Conflicting analytics storage budgets");
    }
    return ledger;
}

class BudgetHandle final : public FileHandle {
public:
    BudgetHandle(FileSystem &fs, unique_ptr<FileHandle> handle, std::shared_ptr<OpenFileCharge> charge)
        : FileHandle(fs, handle->GetPath(), handle->GetFlags()), charge(std::move(charge)), inner(std::move(handle)) {}

    void Close() override {
        inner->Close();
        charge.reset();
    }

    std::shared_ptr<OpenFileCharge> charge;
    unique_ptr<FileHandle> inner;
};

class BudgetFileSystem final : public LocalFileSystem {
public:
    explicit BudgetFileSystem(std::shared_ptr<Ledger> ledger) : ledger(std::move(ledger)) {}

    unique_ptr<FileHandle> OpenFile(const string &name, FileOpenFlags flags,
                                    optional_ptr<FileOpener> opener) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        auto path = fs::u8path(name).lexically_normal();
        const auto owned = Ledger::Inside(ledger->root, path);
        if (flags.OpenForWriting() && !owned) {
            throw IOException("Analytics file mutation outside the derived store");
        }
        std::shared_ptr<OpenFileCharge> charge;
        if (owned) {
            path = ledger->Owned(name);
            std::error_code error;
            const auto kind = fs::symlink_status(path, error);
            if (error && error != std::errc::no_such_file_or_directory) {
                throw IOException("Invalid analytics store file");
            }
            if (!error && fs::exists(kind)) {
                if (!fs::is_regular_file(kind)) {
                    throw IOException("Invalid analytics store file");
                }
                const auto links = fs::hard_link_count(path, error);
                if (error || links != 1) {
                    throw IOException("Invalid analytics store file");
                }
            }
            charge = ledger->Track(path);
        }
        auto handle = local.OpenFile(owned ? path.u8string() : name, flags, opener);
        if (!handle) {
            return nullptr;
        }
        if (flags.OpenForWriting()) {
            if (charge && flags.OverwriteExistingFile() && !flags.CreateFileIfNotExists()) {
                charge->pending = 0;
            }
            ledger->Observe();
        }
        auto result = make_uniq<BudgetHandle>(*this, std::move(handle), std::move(charge));
        result->logger = result->inner->logger;
        return result;
    }

    void Read(FileHandle &h, void *buffer, int64_t bytes, idx_t offset) override {
        local.Read(Inner(h), buffer, bytes, offset);
    }
    int64_t Read(FileHandle &h, void *buffer, int64_t bytes) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        return local.Read(Inner(h), buffer, bytes);
    }
    void Write(FileHandle &h, void *buffer, int64_t bytes, idx_t offset) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        auto &handle = h.Cast<BudgetHandle>();
        const auto current = Length(*handle.inner);
        if (h.GetFlags().OpenForAppending() && bytes > 0) {
            Admit(handle, MinValue(offset, current), End(MaxValue(offset, current), bytes));
        } else {
            Admit(handle, offset, End(offset, bytes));
        }
        local.Write(*handle.inner, buffer, bytes, offset);
        ObserveWrite(h);
    }
    int64_t Write(FileHandle &h, void *buffer, int64_t bytes) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        auto &handle = h.Cast<BudgetHandle>();
        const auto current = Length(*handle.inner);
        const auto offset = h.GetFlags().OpenForAppending() ? current : local.SeekPosition(*handle.inner);
        Admit(handle, offset, End(offset, bytes));
        const auto written = local.Write(*handle.inner, buffer, bytes);
        ObserveWrite(h);
        return written;
    }
    void Truncate(FileHandle &h, int64_t bytes) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        auto &handle = h.Cast<BudgetHandle>();
        const auto length = End(0, bytes);
        const auto current = Length(*handle.inner);
        if (length >= current) {
            Admit(handle, current, length);
        } else {
            RequireTracked(handle);
        }
        local.Truncate(*handle.inner, bytes);
        ledger->Observe();
    }
    int64_t GetFileSize(FileHandle &h) override { return local.GetFileSize(Inner(h)); }
    timestamp_t GetLastModifiedTime(FileHandle &h) override { return local.GetLastModifiedTime(Inner(h)); }
    FileType GetFileType(FileHandle &h) override { return local.GetFileType(Inner(h)); }
    string GetVersionTag(FileHandle &h) override { return local.GetVersionTag(Inner(h)); }
    FileMetadata Stats(FileHandle &h) override { return local.Stats(Inner(h)); }
    void FileSync(FileHandle &h) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        auto &handle = h.Cast<BudgetHandle>();
        local.FileSync(*handle.inner);
        if (handle.charge && !handle.charge->detached) {
            handle.charge->pending = 0;
        }
        ledger->Observe();
    }
    void Seek(FileHandle &h, idx_t offset) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        local.Seek(Inner(h), offset);
    }
    idx_t SeekPosition(FileHandle &h) override { return local.SeekPosition(Inner(h)); }
    bool OnDiskFile(FileHandle &h) override { return local.OnDiskFile(Inner(h)); }
    bool Trim(FileHandle &, idx_t, idx_t) override { return false; }

    void CreateDirectory(const string &name, optional_ptr<FileOpener> opener) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        local.CreateDirectory(ledger->Owned(name).u8string(), opener);
    }
    void RemoveDirectory(const string &name, optional_ptr<FileOpener> opener) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        const auto path = ledger->Owned(name);
        for (const auto &entry : ledger->files) {
            if (Ledger::Inside(path, entry.first) && entry.second.use_count() > 1) {
                throw IOException("Cannot remove an analytics directory with live files");
            }
        }
        local.RemoveDirectory(path.u8string(), opener);
    }
    void RemoveFile(const string &name, optional_ptr<FileOpener> opener) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        const auto path = ledger->Owned(name);
        const auto charge = ledger->PrepareDetach(path);
        local.RemoveFile(path.u8string(), opener);
        ledger->Detach(path, charge);
        ledger->Observe();
    }
    void MoveFile(const string &old_name, const string &new_name, optional_ptr<FileOpener> opener) override {
        std::lock_guard<std::mutex> lock(ledger->mutex);
        const auto old_path = ledger->Owned(old_name);
        auto new_path = ledger->Owned(new_name);
        if (old_path == new_path) {
            return;
        }
        ledger->Reserve(0);
        const auto replaced = ledger->PrepareDetach(new_path);
        auto charge_path = new_path;
        local.MoveFile(old_path.u8string(), new_path.u8string(), opener);
        ledger->Detach(new_path, replaced);
        auto node = ledger->files.extract(old_path);
        if (node) {
            node.key().swap(new_path);
            node.mapped()->path.swap(charge_path);
            ledger->files.insert(std::move(node));
        }
        ledger->Observe();
    }

private:
    void ObserveWrite(FileHandle &handle) {
        if (ledger->observer) {
            const auto extension = fs::u8path(handle.GetPath()).extension();
            ledger->Observe(extension == ".duckdb" ? StorageWrite::Database :
                            extension == ".block" || extension == ".tmp" ? StorageWrite::Spill : StorageWrite::None);
        }
    }
    static FileHandle &Inner(FileHandle &handle) { return *handle.Cast<BudgetHandle>().inner; }
    uint64_t Length(FileHandle &handle) {
        const auto bytes = local.GetFileSize(handle);
        if (bytes < 0) {
            throw IOException("Cannot measure analytics file length");
        }
        return static_cast<uint64_t>(bytes);
    }
    static uint64_t End(uint64_t offset, int64_t bytes) {
        if (bytes < 0 || static_cast<uint64_t>(bytes) > std::numeric_limits<uint64_t>::max() - offset) {
            throw Exhausted();
        }
        return offset + static_cast<uint64_t>(bytes);
    }
    static void RequireTracked(BudgetHandle &handle) {
        if (!handle.charge) {
            throw IOException("Analytics write through an untracked file handle");
        }
        if (handle.charge->detached) {
            throw IOException("Analytics write through a detached file handle");
        }
    }
    void Admit(BudgetHandle &handle, uint64_t start, uint64_t end) {
        RequireTracked(handle);
        auto &charge = *handle.charge;
        const auto size = Measure(charge.path);
        const auto used = ledger->Charge(size, charge.pending);
        const auto first = MinValue(size.apparent, start);
        const auto range = end == start ? 0 : ledger->Round(end) - (first - first % ledger->unit);
        const auto allocated = MaxValue(size.allocated, charge.pending);
        if (range > std::numeric_limits<uint64_t>::max() - allocated) {
            throw Exhausted();
        }
        const auto pending = allocated + range;
        const auto next = MaxValue(ledger->Round(MaxValue(size.apparent, end)), pending);
        ledger->Reserve(next - used);
        charge.pending = pending;
    }

    std::shared_ptr<Ledger> ledger;
    LocalFileSystem local;
};
}

extern "C" uint32_t ycoding_analytics_configure_storage(duckdb_config config, const char *root,
                                                         uint64_t limit, Observer observer) noexcept {
    try {
        auto ledger = GetLedger(root, limit, observer);
        std::lock_guard<std::mutex> lock(ledger->mutex);
        ledger->Reserve(0);
        auto &native = *reinterpret_cast<duckdb::DBConfig *>(config);
        native.file_system = duckdb::make_uniq<duckdb::VirtualFileSystem>(
            duckdb::make_uniq<BudgetFileSystem>(ledger));
        return 0;
    } catch (const Exhausted &) {
        return 1;
    } catch (...) {
        return 2;
    }
}

extern "C" bool ycoding_analytics_measure_storage(const char *root, uint64_t *apparent, uint64_t *allocated) noexcept {
    try {
        const auto size = MeasureRoot(fs::u8path(root));
        *apparent = size.apparent;
        *allocated = size.allocated;
        return true;
    } catch (...) {
        return false;
    }
}
