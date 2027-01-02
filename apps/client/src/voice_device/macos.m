#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/CoreAudio.h>
#import <stdatomic.h>
#import <stdint.h>

enum { FrameSamples = 480, CaptureSlots = 16, LiveSlots = 128, MaxBuffers = 16 };
static const uint64_t Frozen = UINT64_C(1) << 63;

typedef struct {
    uint64_t generation;
    int16_t samples[FrameSamples];
} Captured;

@interface YCVoiceCursor : NSObject {
@public
    _Atomic(uint64_t) played;
}
@end
@implementation YCVoiceCursor
@end

enum { OpenInput = 1, OpenOutput, OpenConversion, OpenTap, OpenEngine, OpenPermission };

@interface YCVoiceAudio : NSObject {
@public
    AVAudioEngine *engine;
    AVAudioPlayerNode *player;
    AVAudioFormat *renderFormat;
    YCVoiceCursor *cursor;
    id observer;
    int openIssue;
    AudioObjectID requestedOutput;
    BOOL tapped;
    uint64_t scheduled;
    _Atomic(uint64_t) gate;
    _Atomic(uint64_t) readHead;
    _Atomic(uint64_t) writeHead;
    _Atomic(bool) lost;
    _Atomic(bool) routeChanged;
    uint32_t slots;
    BOOL keepOldest;
    double rate;
    _Atomic(uint64_t) dropped;
    Captured frames[LiveSlots];
    uint64_t tapGeneration;
    uint64_t conversionGeneration;
    size_t partialLength;
    int16_t partial[FrameSamples];
}
-(void)close;
@end

@implementation YCVoiceAudio
-(instancetype)init {
    if ((self = [super init])) {
        slots = CaptureSlots;
        rate = 24000;
    }
    return self;
}

-(void)close {
    atomic_fetch_or(&cursor->played, Frozen);
    atomic_fetch_or(&gate, 1);
    if (observer) {
        [NSNotificationCenter.defaultCenter removeObserver:observer];
        observer = nil;
    }
    if (tapped) {
        [engine.inputNode removeTapOnBus:0];
        tapped = NO;
    }
    [player stop];
    [engine stop];
}
@end

static void capture(YCVoiceAudio *audio, const int16_t *samples, size_t length, uint64_t gate) {
    if ((gate & 1) || atomic_load(&audio->gate) != gate) return;
    if (audio->tapGeneration != gate) {
        audio->tapGeneration = gate;
        audio->partialLength = 0;
    }
    while (length != 0) {
        size_t count = MIN(length, FrameSamples - audio->partialLength);
        memcpy(audio->partial + audio->partialLength, samples, count * sizeof(int16_t));
        samples += count;
        length -= count;
        audio->partialLength += count;
        if (audio->partialLength != FrameSamples) continue;
        uint64_t write = atomic_load_explicit(&audio->writeHead, memory_order_relaxed);
        if (write - atomic_load_explicit(&audio->readHead, memory_order_acquire) < audio->slots) {
            Captured *slot = &audio->frames[write % audio->slots];
            slot->generation = gate;
            memcpy(slot->samples, audio->partial, sizeof(slot->samples));
            atomic_store_explicit(&audio->writeHead, write + 1, memory_order_release);
        } else if (audio->keepOldest) {
            atomic_fetch_add(&audio->dropped, 1);
        } else {
            atomic_store(&audio->lost, true);
            return;
        }
        audio->partialLength = 0;
    }
}

static void complete(YCVoiceCursor *cursor, uint32_t length) {
    uint64_t played = atomic_load(&cursor->played);
    while (!(played & Frozen) && !atomic_compare_exchange_weak(&cursor->played, &played, played + length)) {}
}

static AVAudioNodeTapBlock make_capture_tap(YCVoiceAudio *audio, AVAudioFormat *device) {
    const AVAudioFrameCount capacity = 4096;
    AVAudioFormat *wire = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:audio->rate channels:1 interleaved:NO];
    AVAudioConverter *converter = [[AVAudioConverter alloc] initFromFormat:device toFormat:wire];
    AVAudioPCMBuffer *converted = [[AVAudioPCMBuffer alloc] initWithPCMFormat:wire frameCapacity:capacity];
    AVAudioPCMBuffer *source = [[AVAudioPCMBuffer alloc] initWithPCMFormat:device frameCapacity:capacity];
    const size_t stride = device.streamDescription->mBytesPerFrame;
    if (!converter || !converted || !source || !stride) return nil;
    converter.downmix = YES;
    __weak YCVoiceAudio *weakAudio = audio;
    return ^(AVAudioPCMBuffer *buffer, __unused AVAudioTime *when) {
        YCVoiceAudio *active = weakAudio;
        if (!active || atomic_load(&active->lost)) return;
        uint64_t generation = atomic_load(&active->gate);
        if (generation & 1) return;
        if (![buffer.format isEqual:device]) {
            atomic_store(&active->routeChanged, true);
            atomic_store(&active->lost, true);
            return;
        }
        if (generation != active->conversionGeneration) {
            [converter reset];
            active->conversionGeneration = generation;
        }
        const AudioBufferList *inputBuffers = buffer.audioBufferList;
        __block AVAudioFrameCount consumed = 0;
        BOOL more;
        do {
            AVAudioFrameCount before = consumed;
            converted.frameLength = 0;
            AVAudioConverterOutputStatus result = [converter convertToBuffer:converted error:nil withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount packets, AVAudioConverterInputStatus *status) {
                AVAudioFrameCount length = MIN(MIN(packets, capacity), buffer.frameLength - consumed);
                if (!length) {
                    *status = AVAudioConverterInputStatus_NoDataNow;
                    return nil;
                }
                source.frameLength = length;
                AudioBufferList *packet = source.mutableAudioBufferList;
                for (UInt32 i = 0; i < packet->mNumberBuffers; ++i) {
                    const uint8_t *base = inputBuffers->mBuffers[i].mData;
                    memcpy(packet->mBuffers[i].mData, base + consumed * stride, length * stride);
                }
                consumed += length;
                *status = AVAudioConverterInputStatus_HaveData;
                return source;
            }];
            if (result == AVAudioConverterOutputStatus_Error) {
                atomic_store(&active->lost, true);
                return;
            }
            capture(active, converted.int16ChannelData[0], converted.frameLength, generation);
            more = (consumed < buffer.frameLength && consumed > before) || converted.frameLength == capacity;
        } while (more && !atomic_load(&active->lost));
    };
}

int yc_voice_permission(void) {
    @autoreleasepool {
        switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]) {
            case AVAuthorizationStatusAuthorized: return 1;
            case AVAuthorizationStatusNotDetermined: return 0;
            default: return -1;
        }
    }
}

void yc_voice_request_permission(void) {
    @autoreleasepool {
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(__unused BOOL granted) {}];
    }
}

static NSString *preferred_output_uid = nil;

void yc_voice_prefer_output(const char *uid) {
    @autoreleasepool {
        NSString *next = uid && *uid ? [NSString stringWithUTF8String:uid] : nil;
        @synchronized([YCVoiceAudio class]) {
            preferred_output_uid = next;
        }
    }
}

static NSString *selected_uid(void) {
    @synchronized([YCVoiceAudio class]) {
        return preferred_output_uid;
    }
}

static AudioObjectID output_for_uid(NSString *uid) {
    if (!uid) return kAudioObjectUnknown;
    AudioObjectPropertyAddress address = {kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, 0};
    CFStringRef key = (__bridge CFStringRef)uid;
    AudioObjectID device = kAudioObjectUnknown;
    UInt32 length = sizeof device;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, sizeof key, &key, &length, &device) != noErr) return kAudioObjectUnknown;
    return device;
}

static NSString *device_string(AudioObjectID device, AudioObjectPropertySelector selector) {
    AudioObjectPropertyAddress address = {selector, kAudioObjectPropertyScopeGlobal, 0};
    CFStringRef value = NULL;
    UInt32 length = sizeof value;
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &length, &value) != noErr || !value) return nil;
    return (__bridge_transfer NSString *)value;
}

static BOOL offers_output(AudioObjectID device) {
    AudioObjectPropertyAddress address = {kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput, 0};
    UInt32 length = 0;
    if (AudioObjectGetPropertyDataSize(device, &address, 0, NULL, &length) != noErr || length == 0) return NO;
    address = (AudioObjectPropertyAddress){kAudioDevicePropertyIsHidden, kAudioObjectPropertyScopeGlobal, 0};
    UInt32 hidden = 0;
    length = sizeof hidden;
    return AudioObjectGetPropertyData(device, &address, 0, NULL, &length, &hidden) != noErr || hidden == 0;
}

static BOOL resolve_output(AudioObjectID *device) {
    NSString *uid = selected_uid();
    *device = output_for_uid(uid);
    return !uid || (*device != kAudioObjectUnknown && offers_output(*device));
}

bool yc_voice_outputs(char *buffer, uint32_t size) {
    @autoreleasepool {
        AudioObjectPropertyAddress address = {kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, 0};
        UInt32 length = 0;
        if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &address, 0, NULL, &length) != noErr) return false;
        NSMutableData *storage = [NSMutableData dataWithLength:length];
        AudioObjectID *devices = storage.mutableBytes;
        if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, NULL, &length, devices) != noErr) return false;
        NSMutableString *lines = [NSMutableString string];
        NSCharacterSet *breaks = [NSCharacterSet characterSetWithCharactersInString:@"\t\n\r"];
        for (UInt32 index = 0; index < length / sizeof *devices; index++) {
            if (!offers_output(devices[index])) continue;
            NSString *uid = device_string(devices[index], kAudioDevicePropertyDeviceUID);
            NSString *name = device_string(devices[index], kAudioObjectPropertyName);
            if (!uid || !name || [uid hasPrefix:@"VPAUAggregate"]) continue;
            [lines appendFormat:@"%@\t%@\n", uid, [[name componentsSeparatedByCharactersInSet:breaks] componentsJoinedByString:@" "]];
        }
        return [lines getCString:buffer maxLength:size encoding:NSUTF8StringEncoding];
    }
}

bool yc_voice_preferred_output(char *buffer, uint32_t size) {
    @autoreleasepool {
        AudioObjectID device = output_for_uid(selected_uid());
        if (device == kAudioObjectUnknown) return false;
        NSString *uid = device_string(device, kAudioDevicePropertyDeviceUID);
        return uid && [uid getCString:buffer maxLength:size encoding:NSUTF8StringEncoding];
    }
}

static BOOL output_matches(AVAudioEngine *engine, AudioObjectID requested) {
    if (requested == kAudioObjectUnknown) return YES;
    AudioUnit unit = engine.outputNode.audioUnit;
    AudioObjectID current = kAudioObjectUnknown;
    UInt32 length = sizeof current;
    return unit && AudioUnitGetProperty(unit, kAudioOutputUnitProperty_CurrentDevice,
        kAudioUnitScope_Global, 0, &current, &length) == noErr && current == requested;
}

static BOOL route_output(AVAudioEngine *engine, AudioObjectID requested) {
    if (!output_matches(engine, requested)) {
        AudioUnit unit = engine.outputNode.audioUnit;
        if (!unit || AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice,
            kAudioUnitScope_Global, 0, &requested, sizeof requested) != noErr) return NO;
    }
    AVAudioFormat *format = [engine.outputNode outputFormatForBus:0];
    return format.sampleRate > 0 && format.channelCount > 0;
}

typedef BOOL (^YCVoiceEngineAttempt)(YCVoiceAudio *audio, double rate, AVAudioFrameCount ioFrames, BOOL voiceProcessing);
typedef int (^YCVoiceAccess)(void);

static BOOL microphone_authorized(YCVoiceAudio *audio, YCVoiceAccess access) {
    if (!access || access() == 1) return YES;
    audio->openIssue = OpenPermission;
    return NO;
}

static BOOL start_engine(YCVoiceAudio *audio, YCVoiceAccess access, BOOL (^start)(void)) {
    return microphone_authorized(audio, access) && start();
}

static BOOL configure_engine(YCVoiceAudio *audio, double rate, AVAudioFrameCount ioFrames, BOOL voiceProcessing, YCVoiceAccess access) {
    AVAudioEngine *engine = nil;
    AVAudioInputNode *input = nil;
    AVAudioPlayerNode *player = nil;
    BOOL tapped = NO;
    @try {
        audio->openIssue = OpenInput;
        engine = [AVAudioEngine new];
        input = engine.inputNode;
        if (voiceProcessing && ![input setVoiceProcessingEnabled:YES error:nil]) {
            [engine stop];
            return NO;
        }
        audio->openIssue = OpenOutput;
        if (!route_output(engine, audio->requestedOutput)) {
            [engine stop];
            return NO;
        }
        player = [AVAudioPlayerNode new];
        AVAudioFormat *renderFormat = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:rate channels:1];
        [engine attachNode:player];
        [engine connect:player to:engine.mainMixerNode format:renderFormat];
        audio->openIssue = OpenInput;
        AVAudioFormat *device = [input outputFormatForBus:0];
        AVAudioFormat *hardware = [input inputFormatForBus:0];
        if (hardware.sampleRate <= 0 || hardware.channelCount == 0) {
            [engine stop];
            return NO;
        }
        if (device.sampleRate != hardware.sampleRate || !device.channelCount) {
            device = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:hardware.sampleRate channels:hardware.channelCount];
            if (!device) {
                [engine stop];
                return NO;
            }
        }
        audio->openIssue = OpenConversion;
        AVAudioNodeTapBlock tap = make_capture_tap(audio, device);
        if (!tap) {
            [engine stop];
            return NO;
        }

        audio->openIssue = OpenTap;
        [input installTapOnBus:0 bufferSize:ioFrames format:device block:tap];
        tapped = YES;
        audio->openIssue = OpenEngine;
        [engine prepare];
        BOOL started = start_engine(audio, access, ^BOOL { return [engine startAndReturnError:nil]; });
        if (started) audio->openIssue = OpenOutput;
        if (!started || !output_matches(engine, audio->requestedOutput)) {
            [input removeTapOnBus:0];
            [player stop];
            [engine stop];
            return NO;
        }
        audio->engine = engine;
        audio->player = player;
        audio->renderFormat = renderFormat;
        audio->tapped = YES;
        return YES;
    } @catch (__unused NSException *exception) {
        if (tapped && input) [input removeTapOnBus:0];
        if (player) [player stop];
        if (engine) [engine stop];
        return NO;
    }
}

static BOOL open_engine_with_fallback(
    YCVoiceAudio *audio,
    double rate,
    AVAudioFrameCount ioFrames,
    YCVoiceAccess access,
    YCVoiceEngineAttempt attempt
) {
    if (!microphone_authorized(audio, access)) return NO;
    if (attempt(audio, rate, ioFrames, YES)) return YES;
    if (audio->openIssue == OpenPermission || !microphone_authorized(audio, access)) return NO;
    return attempt(audio, rate, ioFrames, NO);
}

static void *open_audio(double rate, uint32_t slots, BOOL keepOldest, AVAudioFrameCount ioFrames, YCVoiceAccess access, int *issue) {
    @autoreleasepool {
        YCVoiceAudio *audio = [YCVoiceAudio new];
        audio->cursor = [YCVoiceCursor new];
        audio->rate = rate;
        audio->slots = slots;
        audio->keepOldest = keepOldest;
        if (!resolve_output(&audio->requestedOutput)) {
            *issue = OpenOutput;
            return NULL;
        }
        if (!open_engine_with_fallback(audio, rate, ioFrames, access, ^BOOL(YCVoiceAudio *target, double targetRate, AVAudioFrameCount targetFrames, BOOL voiceProcessing) {
            return configure_engine(target, targetRate, targetFrames, voiceProcessing, access);
        })) {
            *issue = audio->openIssue;
            [audio close];
            return NULL;
        }
        __weak YCVoiceAudio *weakAudio = audio;
        audio->observer = [NSNotificationCenter.defaultCenter addObserverForName:AVAudioEngineConfigurationChangeNotification object:audio->engine queue:nil usingBlock:^(__unused NSNotification *note) {
            YCVoiceAudio *active = weakAudio;
            if (active) {
                atomic_store(&active->routeChanged, true);
                atomic_store(&active->lost, true);
            }
        }];
        return (__bridge_retained void *)audio;
    }
}

void *yc_voice_open_output(void) {
    @autoreleasepool {
        YCVoiceAudio *audio = [YCVoiceAudio new];
        audio->cursor = [YCVoiceCursor new];
        @try {
            audio->engine = [AVAudioEngine new];
            if (!resolve_output(&audio->requestedOutput) || !route_output(audio->engine, audio->requestedOutput)) {
                [audio close];
                return NULL;
            }
            audio->player = [AVAudioPlayerNode new];
            audio->renderFormat = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:24000 channels:1];
            [audio->engine attachNode:audio->player];
            [audio->engine connect:audio->player to:audio->engine.mainMixerNode format:audio->renderFormat];
            if (![audio->engine startAndReturnError:nil] || !output_matches(audio->engine, audio->requestedOutput)) {
                [audio close];
                return NULL;
            }
            __weak YCVoiceAudio *weakAudio = audio;
            audio->observer = [NSNotificationCenter.defaultCenter addObserverForName:AVAudioEngineConfigurationChangeNotification object:audio->engine queue:nil usingBlock:^(__unused NSNotification *note) {
                YCVoiceAudio *active = weakAudio;
                if (active) atomic_store(&active->lost, true);
            }];
            return (__bridge_retained void *)audio;
        } @catch (__unused NSException *exception) {
            [audio close];
            return NULL;
        }
    }
}

void *yc_voice_open(int *issue) {
    return open_audio(24000, CaptureSlots, NO, 512, ^int { return yc_voice_permission(); }, issue);
}

void *yc_voice_open_live(int *issue) {
    return open_audio(48000, LiveSlots, YES, 480, ^int { return yc_voice_permission(); }, issue);
}

bool yc_voice_route_changed(void *handle) {
    YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
    return atomic_load(&audio->routeChanged);
}

void yc_voice_retire(void *handle) {
    @autoreleasepool {
        YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
        [audio close];
        audio->player = nil;
        audio->engine = nil;
    }
}

bool yc_voice_running(void *handle) {
    @autoreleasepool {
        YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
        return !atomic_load(&audio->lost) && audio->engine.isRunning;
    }
}

void yc_voice_mute(void *handle, bool muted) {
    YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
    uint64_t gate = atomic_load(&audio->gate);
    if (!!(gate & 1) == muted) return;
    atomic_store(&audio->gate, ((gate & ~UINT64_C(1)) + 2) | muted);
    atomic_store_explicit(&audio->readHead, atomic_load_explicit(&audio->writeHead, memory_order_acquire), memory_order_release);
}

bool yc_voice_read(void *handle, int16_t *samples) {
    YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
    uint64_t last = atomic_load_explicit(&audio->writeHead, memory_order_acquire);
    uint64_t gate = atomic_load(&audio->gate);
    for (uint64_t read = atomic_load_explicit(&audio->readHead, memory_order_relaxed); read != last; ++read) {
        const Captured *slot = &audio->frames[read % audio->slots];
        bool use = slot->generation == gate && !(gate & 1);
        if (use) memcpy(samples, slot->samples, sizeof(slot->samples));
        atomic_store_explicit(&audio->readHead, read + 1, memory_order_release);
        if (use) return true;
    }
    return false;
}

uint64_t yc_voice_played(void *handle) {
    YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
    return atomic_load(&audio->cursor->played) & ~Frozen;
}

bool yc_voice_play(void *handle, const int16_t *samples, uint32_t length) {
    @autoreleasepool {
        YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
        if (length == 0 || length > FrameSamples || !yc_voice_running(handle)) return false;
        if (audio->scheduled - yc_voice_played(handle) >= MaxBuffers * FrameSamples) return false;
        AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:audio->renderFormat frameCapacity:length];
        if (!buffer) return false;
        buffer.frameLength = length;
        float *output = buffer.floatChannelData[0];
        for (uint32_t i = 0; i < length; ++i) output[i] = samples[i] / 32768.0f;
        YCVoiceCursor *cursor = audio->cursor;
        audio->scheduled += length;
        @try {
            [audio->player scheduleBuffer:buffer completionCallbackType:AVAudioPlayerNodeCompletionDataPlayedBack completionHandler:^(AVAudioPlayerNodeCompletionCallbackType result) {
                if (result == AVAudioPlayerNodeCompletionDataPlayedBack) complete(cursor, length);
            }];
            if (!audio->player.isPlaying) [audio->player play];
            return true;
        } @catch (__unused NSException *exception) {
            return false;
        }
    }
}

uint64_t yc_voice_interrupt(void *handle) {
    @autoreleasepool {
        YCVoiceAudio *audio = (__bridge YCVoiceAudio *)handle;
        uint64_t result = atomic_fetch_or(&audio->cursor->played, Frozen) & ~Frozen;
        [audio->player stop];
        audio->cursor = [YCVoiceCursor new];
        audio->scheduled = 0;
        return result;
    }
}

void yc_voice_close(void *handle) {
    @autoreleasepool {
        YCVoiceAudio *audio = (__bridge_transfer YCVoiceAudio *)handle;
        [audio close];
    }
}

bool yc_voice_output_name(char *buffer, uint32_t size) {
    AudioObjectPropertyAddress address = {kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal, 0};
    AudioObjectID device = kAudioObjectUnknown;
    UInt32 length = sizeof device;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, NULL, &length, &device) != noErr || device == kAudioObjectUnknown) return false;
    AudioObjectID preferred;
    if (!resolve_output(&preferred)) return false;
    if (preferred != kAudioObjectUnknown) device = preferred;
    address.mSelector = kAudioObjectPropertyName;
    CFStringRef name = NULL;
    length = sizeof name;
    if (AudioObjectGetPropertyData(device, &address, 0, NULL, &length, &name) != noErr || !name) return false;
    return [(__bridge_transfer NSString *)name getCString:buffer maxLength:size encoding:NSUTF8StringEncoding];
}
