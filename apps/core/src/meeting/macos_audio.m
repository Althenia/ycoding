#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <CoreAudio/CoreAudio.h>
#import <Foundation/Foundation.h>
#import <errno.h>
#import <pthread.h>
#import <stdatomic.h>
#import <stdint.h>
#import <stdio.h>
#import <stdlib.h>
#import <string.h>
#import <time.h>
#import <unistd.h>

enum {
    YC_MEETING_RING_CAP = 524288,
    YC_MEETING_RING_MASK = YC_MEETING_RING_CAP - 1,
};

typedef struct {
    AudioObjectID tap_id;
    AudioObjectID aggregate_id;
    AudioDeviceIOProcID io_proc_id;
    uint32_t sample_rate;
    uint32_t channels;
    BOOL non_interleaved;
    BOOL is_float;
    BOOL is_int16;
    _Atomic(bool) stopped;
    _Atomic(uint64_t) read_head;
    _Atomic(uint64_t) write_head;
    _Atomic(uint64_t) dropped;
    float ring[YC_MEETING_RING_CAP];
} YCMeetingAudio;

static void write_err(char *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) {
        return;
    }
    snprintf(buf, cap, "%s", msg ? msg : "unknown error");
}

static void push_sample(YCMeetingAudio *audio, float sample) {
    uint64_t write = atomic_load_explicit(&audio->write_head, memory_order_relaxed);
    uint64_t read = atomic_load_explicit(&audio->read_head, memory_order_acquire);
    if (write - read >= YC_MEETING_RING_CAP) {
        atomic_fetch_add_explicit(&audio->dropped, 1, memory_order_relaxed);
        return;
    }
    audio->ring[write & YC_MEETING_RING_MASK] = sample;
    atomic_store_explicit(&audio->write_head, write + 1, memory_order_release);
}

static OSStatus meeting_io_proc(
    AudioDeviceID __unused device,
    const AudioTimeStamp * __unused now,
    const AudioBufferList *input_data,
    const AudioTimeStamp * __unused input_time,
    AudioBufferList * __unused output_data,
    const AudioTimeStamp * __unused output_time,
    void *client_data
) {
    YCMeetingAudio *audio = (YCMeetingAudio *)client_data;
    if (!audio || atomic_load_explicit(&audio->stopped, memory_order_acquire) || !input_data || input_data->mNumberBuffers == 0) {
        return noErr;
    }
    if (audio->is_float) {
        if (audio->non_interleaved) {
            UInt32 num_buffers = input_data->mNumberBuffers;
            UInt32 frames = input_data->mBuffers[0].mDataByteSize / sizeof(float);
            float scale = num_buffers > 0 ? (1.0f / (float)num_buffers) : 1.0f;
            for (UInt32 f = 0; f < frames; ++f) {
                float sum = 0.0f;
                for (UInt32 b = 0; b < num_buffers; ++b) {
                    const float *ptr = (const float *)input_data->mBuffers[b].mData;
                    if (ptr && f * sizeof(float) < input_data->mBuffers[b].mDataByteSize) {
                        sum += ptr[f];
                    }
                }
                push_sample(audio, sum * scale);
            }
        } else {
            const AudioBuffer *buf = &input_data->mBuffers[0];
            const float *ptr = (const float *)buf->mData;
            if (!ptr) {
                return noErr;
            }
            UInt32 ch = buf->mNumberChannels > 0 ? buf->mNumberChannels : (audio->channels > 0 ? audio->channels : 1);
            UInt32 total = buf->mDataByteSize / sizeof(float);
            UInt32 frames = total / ch;
            float scale = 1.0f / (float)ch;
            for (UInt32 f = 0; f < frames; ++f) {
                float sum = 0.0f;
                for (UInt32 c = 0; c < ch; ++c) {
                    sum += ptr[f * ch + c];
                }
                push_sample(audio, sum * scale);
            }
        }
    } else if (audio->is_int16) {
        const AudioBuffer *buf = &input_data->mBuffers[0];
        const int16_t *ptr = (const int16_t *)buf->mData;
        if (!ptr) {
            return noErr;
        }
        UInt32 ch = buf->mNumberChannels > 0 ? buf->mNumberChannels : (audio->channels > 0 ? audio->channels : 1);
        UInt32 total = buf->mDataByteSize / sizeof(int16_t);
        UInt32 frames = total / ch;
        float scale = 1.0f / ((float)ch * 32768.0f);
        for (UInt32 f = 0; f < frames; ++f) {
            float sum = 0.0f;
            for (UInt32 c = 0; c < ch; ++c) {
                sum += (float)ptr[f * ch + c];
            }
            push_sample(audio, sum * scale);
        }
    }
    return noErr;
}

static void cleanup_audio(YCMeetingAudio *audio) {
    if (!audio) {
        return;
    }
    atomic_store_explicit(&audio->stopped, true, memory_order_release);
    if (audio->aggregate_id != kAudioObjectUnknown && audio->io_proc_id != NULL) {
        AudioDeviceStop(audio->aggregate_id, audio->io_proc_id);
        AudioDeviceDestroyIOProcID(audio->aggregate_id, audio->io_proc_id);
        audio->io_proc_id = NULL;
    }
    if (audio->aggregate_id != kAudioObjectUnknown) {
        AudioHardwareDestroyAggregateDevice(audio->aggregate_id);
        audio->aggregate_id = kAudioObjectUnknown;
    }
    if (@available(macOS 14.2, *)) {
        if (audio->tap_id != kAudioObjectUnknown) {
            AudioHardwareDestroyProcessTap(audio->tap_id);
            audio->tap_id = kAudioObjectUnknown;
        }
    }
    free(audio);
}

void *yc_meeting_audio_start(uint32_t *out_sample_rate, char *err_buf, size_t err_cap) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            YCMeetingAudio *audio = (YCMeetingAudio *)calloc(1, sizeof(YCMeetingAudio));
            if (!audio) {
                write_err(err_buf, err_cap, "Out of memory allocating meeting audio capture");
                return NULL;
            }
            audio->tap_id = kAudioObjectUnknown;
            audio->aggregate_id = kAudioObjectUnknown;
            audio->io_proc_id = NULL;
            atomic_store(&audio->stopped, false);
            atomic_store(&audio->read_head, 0);
            atomic_store(&audio->write_head, 0);
            atomic_store(&audio->dropped, 0);

            NSMutableArray<NSNumber *> *excluded = [NSMutableArray array];
            pid_t self_pid = getpid();
            AudioObjectPropertyAddress pid_addr = {
                kAudioHardwarePropertyTranslatePIDToProcessObject,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            AudioObjectID self_obj = kAudioObjectUnknown;
            UInt32 self_size = sizeof(self_obj);
            if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &pid_addr, sizeof(self_pid), &self_pid, &self_size, &self_obj) == noErr &&
                self_obj != kAudioObjectUnknown) {
                [excluded addObject:@(self_obj)];
            }

            CATapDescription *desc = [[CATapDescription alloc] initStereoGlobalTapButExcludeProcesses:excluded];
            desc.name = @"YCoding Meeting Audio";
            desc.UUID = [NSUUID UUID];
            desc.muteBehavior = CATapUnmuted;
            desc.privateTap = YES;

            AudioObjectID tap_id = kAudioObjectUnknown;
            OSStatus status = AudioHardwareCreateProcessTap(desc, &tap_id);
            if (status != noErr || tap_id == kAudioObjectUnknown) {
                char msg[256];
                snprintf(
                    msg,
                    sizeof(msg),
                    "System audio capture could not start (OSStatus %d). Allow System Audio Recording for YCoding in System Settings -> Privacy & Security -> Screen & System Audio Recording.",
                    (int)status
                );
                write_err(err_buf, err_cap, msg);
                cleanup_audio(audio);
                return NULL;
            }
            audio->tap_id = tap_id;

            AudioStreamBasicDescription tap_format;
            memset(&tap_format, 0, sizeof(tap_format));
            AudioObjectPropertyAddress fmt_addr = {
                kAudioTapPropertyFormat,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain,
            };
            UInt32 fmt_size = sizeof(tap_format);
            status = AudioObjectGetPropertyData(tap_id, &fmt_addr, 0, NULL, &fmt_size, &tap_format);
            if (status != noErr || tap_format.mSampleRate < 8000.0 || tap_format.mSampleRate > 192000.0) {
                char msg[192];
                snprintf(msg, sizeof(msg), "Unable to read system audio tap format (OSStatus %d)", (int)status);
                write_err(err_buf, err_cap, msg);
                cleanup_audio(audio);
                return NULL;
            }
            audio->sample_rate = (uint32_t)(tap_format.mSampleRate + 0.5);
            audio->channels = tap_format.mChannelsPerFrame > 0 ? (uint32_t)tap_format.mChannelsPerFrame : 2;
            audio->non_interleaved = (tap_format.mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
            audio->is_float = (tap_format.mFormatFlags & kAudioFormatFlagIsFloat) != 0 && tap_format.mBitsPerChannel == 32;
            audio->is_int16 = (tap_format.mFormatFlags & kAudioFormatFlagIsSignedInteger) != 0 && tap_format.mBitsPerChannel == 16;
            if (!audio->is_float && !audio->is_int16) {
                write_err(err_buf, err_cap, "Unsupported system audio tap sample format");
                cleanup_audio(audio);
                return NULL;
            }

            NSString *agg_uid = [NSString stringWithFormat:@"dev.althenia.ycoding.meeting-tap.%@", [NSUUID UUID].UUIDString];
            NSDictionary *sub_tap = @{
                @kAudioSubTapUIDKey: desc.UUID.UUIDString,
                @kAudioSubTapDriftCompensationKey: @YES,
            };
            NSDictionary *agg_dict = @{
                @kAudioAggregateDeviceNameKey: @"YCoding Meeting Tap",
                @kAudioAggregateDeviceUIDKey: agg_uid,
                @kAudioAggregateDeviceIsPrivateKey: @YES,
                @kAudioAggregateDeviceIsStackedKey: @NO,
                @kAudioAggregateDeviceTapAutoStartKey: @YES,
                @kAudioAggregateDeviceTapListKey: @[sub_tap],
            };
            AudioObjectID aggregate_id = kAudioObjectUnknown;
            status = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)agg_dict, &aggregate_id);
            if (status != noErr || aggregate_id == kAudioObjectUnknown) {
                char msg[192];
                snprintf(msg, sizeof(msg), "Unable to create CoreAudio tap aggregate device (OSStatus %d)", (int)status);
                write_err(err_buf, err_cap, msg);
                cleanup_audio(audio);
                return NULL;
            }
            audio->aggregate_id = aggregate_id;

            AudioDeviceIOProcID proc_id = NULL;
            status = AudioDeviceCreateIOProcID(aggregate_id, meeting_io_proc, audio, &proc_id);
            if (status != noErr || proc_id == NULL) {
                char msg[192];
                snprintf(msg, sizeof(msg), "Unable to install CoreAudio tap callback (OSStatus %d)", (int)status);
                write_err(err_buf, err_cap, msg);
                cleanup_audio(audio);
                return NULL;
            }
            audio->io_proc_id = proc_id;

            status = AudioDeviceStart(aggregate_id, proc_id);
            if (status != noErr) {
                char msg[192];
                snprintf(msg, sizeof(msg), "Unable to start CoreAudio tap device (OSStatus %d)", (int)status);
                write_err(err_buf, err_cap, msg);
                cleanup_audio(audio);
                return NULL;
            }

            if (out_sample_rate) {
                *out_sample_rate = audio->sample_rate;
            }
            return audio;
        } else {
            write_err(err_buf, err_cap, "Native system audio capture requires macOS 14.2 or newer.");
            return NULL;
        }
    }
}

size_t yc_meeting_audio_drain(void *handle, float *out_samples, size_t max_samples) {
    YCMeetingAudio *audio = (YCMeetingAudio *)handle;
    if (!audio || !out_samples || max_samples == 0) {
        return 0;
    }
    uint64_t read = atomic_load_explicit(&audio->read_head, memory_order_relaxed);
    uint64_t write = atomic_load_explicit(&audio->write_head, memory_order_acquire);
    uint64_t avail = write - read;
    if (avail == 0) {
        return 0;
    }
    size_t count = (size_t)(avail < (uint64_t)max_samples ? avail : (uint64_t)max_samples);
    for (size_t i = 0; i < count; ++i) {
        out_samples[i] = audio->ring[(read + i) & YC_MEETING_RING_MASK];
    }
    atomic_store_explicit(&audio->read_head, read + count, memory_order_release);
    return count;
}

uint64_t yc_meeting_audio_dropped(void *handle) {
    YCMeetingAudio *audio = (YCMeetingAudio *)handle;
    if (!audio) {
        return 0;
    }
    return atomic_load_explicit(&audio->dropped, memory_order_relaxed);
}

void yc_meeting_audio_stop(void *handle) {
    @autoreleasepool {
        cleanup_audio((YCMeetingAudio *)handle);
    }
}

enum {
    YC_OUT_SAMPLE_RATE = 24000,
    YC_OUT_BUF_SAMPLES = 960,
    YC_OUT_BUF_BYTES = YC_OUT_BUF_SAMPLES * sizeof(int16_t),
    YC_OUT_NUM_BUFFERS = 4,
    YC_OUT_WAIT_NS = 20000000,
};

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[YC_OUT_NUM_BUFFERS];
    bool buffer_free[YC_OUT_NUM_BUFFERS];
    size_t in_flight;
    bool started;
    bool cancelled;
    bool failed;
    // Lock order: api_mutex -> mutex. AudioQueue callback acquires only mutex.
    pthread_mutex_t api_mutex;
    pthread_mutex_t mutex;
    pthread_cond_t cond;
} YCMeetingOutput;

static void meeting_output_wait_timeout(struct timespec *deadline) {
    clock_gettime(CLOCK_REALTIME, deadline);
    deadline->tv_nsec += YC_OUT_WAIT_NS;
    if (deadline->tv_nsec >= 1000000000L) {
        deadline->tv_sec += 1;
        deadline->tv_nsec -= 1000000000L;
    }
}

static void meeting_output_callback(
    void *user_data,
    AudioQueueRef __unused queue,
    AudioQueueBufferRef buffer
) {
    YCMeetingOutput *output = (YCMeetingOutput *)user_data;
    if (!output || !buffer) {
        return;
    }
    pthread_mutex_lock(&output->mutex);
    for (int i = 0; i < YC_OUT_NUM_BUFFERS; ++i) {
        if (output->buffers[i] == buffer) {
            if (!output->buffer_free[i]) {
                output->buffer_free[i] = true;
                if (output->in_flight > 0) {
                    output->in_flight -= 1;
                }
            }
            break;
        }
    }
    pthread_cond_broadcast(&output->cond);
    pthread_mutex_unlock(&output->mutex);
}

void *yc_meeting_output_open(char *err_buf, size_t err_cap) {
    YCMeetingOutput *output = (YCMeetingOutput *)calloc(1, sizeof(YCMeetingOutput));
    if (!output) {
        write_err(err_buf, err_cap, "Out of memory allocating private meeting audio output");
        return NULL;
    }
    if (pthread_mutex_init(&output->api_mutex, NULL) != 0) {
        free(output);
        write_err(err_buf, err_cap, "Unable to initialize private audio API mutex");
        return NULL;
    }
    if (pthread_mutex_init(&output->mutex, NULL) != 0) {
        pthread_mutex_destroy(&output->api_mutex);
        free(output);
        write_err(err_buf, err_cap, "Unable to initialize private audio state mutex");
        return NULL;
    }
    if (pthread_cond_init(&output->cond, NULL) != 0) {
        pthread_mutex_destroy(&output->mutex);
        pthread_mutex_destroy(&output->api_mutex);
        free(output);
        write_err(err_buf, err_cap, "Unable to initialize private audio condition variable");
        return NULL;
    }

    AudioStreamBasicDescription format = {0};
    format.mSampleRate = (Float64)YC_OUT_SAMPLE_RATE;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kLinearPCMFormatFlagIsSignedInteger | kLinearPCMFormatFlagIsPacked;
    format.mBytesPerPacket = sizeof(int16_t);
    format.mFramesPerPacket = 1;
    format.mBytesPerFrame = sizeof(int16_t);
    format.mChannelsPerFrame = 1;
    format.mBitsPerChannel = 16;

    OSStatus status = AudioQueueNewOutput(
        &format,
        meeting_output_callback,
        output,
        NULL,
        NULL,
        0,
        &output->queue
    );
    if (status != noErr || output->queue == NULL) {
        char msg[192];
        snprintf(msg, sizeof(msg), "Unable to open private meeting audio output (OSStatus %d)", (int)status);
        write_err(err_buf, err_cap, msg);
        pthread_cond_destroy(&output->cond);
        pthread_mutex_destroy(&output->mutex);
        pthread_mutex_destroy(&output->api_mutex);
        free(output);
        return NULL;
    }

    for (int i = 0; i < YC_OUT_NUM_BUFFERS; ++i) {
        status = AudioQueueAllocateBuffer(output->queue, YC_OUT_BUF_BYTES, &output->buffers[i]);
        if (status != noErr || output->buffers[i] == NULL) {
            char msg[192];
            snprintf(msg, sizeof(msg), "Unable to allocate private audio output buffer (OSStatus %d)", (int)status);
            write_err(err_buf, err_cap, msg);
            AudioQueueDispose(output->queue, true);
            pthread_cond_destroy(&output->cond);
            pthread_mutex_destroy(&output->mutex);
            pthread_mutex_destroy(&output->api_mutex);
            free(output);
            return NULL;
        }
        output->buffer_free[i] = true;
    }
    return output;
}

int yc_meeting_output_write(
    void *handle,
    const int16_t *samples,
    size_t count,
    char *err_buf,
    size_t err_cap
) {
    YCMeetingOutput *output = (YCMeetingOutput *)handle;
    if (!output || !samples || count == 0 || count > YC_OUT_BUF_SAMPLES) {
        write_err(err_buf, err_cap, "Invalid private audio output buffer");
        return 2;
    }
    int slot = -1;
    pthread_mutex_lock(&output->mutex);
    for (int i = 0; i < YC_OUT_NUM_BUFFERS; ++i) {
        if (output->buffer_free[i]) {
            slot = i;
            break;
        }
    }
    if (slot < 0 && !output->cancelled && !output->failed) {
        struct timespec deadline;
        meeting_output_wait_timeout(&deadline);
        (void)pthread_cond_timedwait(&output->cond, &output->mutex, &deadline);
        for (int i = 0; i < YC_OUT_NUM_BUFFERS; ++i) {
            if (output->buffer_free[i]) {
                slot = i;
                break;
            }
        }
    }
    if (output->cancelled) {
        pthread_mutex_unlock(&output->mutex);
        return 1;
    }
    if (output->failed) {
        pthread_mutex_unlock(&output->mutex);
        write_err(err_buf, err_cap, "Private meeting audio output stopped after a device error");
        return 2;
    }
    if (slot < 0) {
        pthread_mutex_unlock(&output->mutex);
        return 3;
    }
    output->buffer_free[slot] = false;
    output->in_flight += 1;
    AudioQueueBufferRef buffer = output->buffers[slot];
    pthread_mutex_unlock(&output->mutex);

    size_t byte_count = count * sizeof(int16_t);
    memcpy(buffer->mAudioData, samples, byte_count);
    buffer->mAudioDataByteSize = (UInt32)byte_count;

    pthread_mutex_lock(&output->api_mutex);
    pthread_mutex_lock(&output->mutex);
    bool cancelled = output->cancelled;
    bool failed = output->failed;
    if (cancelled || failed) {
        output->buffer_free[slot] = true;
        if (output->in_flight > 0) {
            output->in_flight -= 1;
        }
        pthread_cond_broadcast(&output->cond);
        pthread_mutex_unlock(&output->mutex);
        pthread_mutex_unlock(&output->api_mutex);
        if (!cancelled) {
            write_err(err_buf, err_cap, "Private meeting audio output stopped after a device error");
        }
        return cancelled ? 1 : 2;
    }
    bool need_start = !output->started;
    pthread_mutex_unlock(&output->mutex);

    OSStatus status = AudioQueueEnqueueBuffer(output->queue, buffer, 0, NULL);
    if (status == noErr && need_start) {
        status = AudioQueueStart(output->queue, NULL);
        if (status == noErr) {
            pthread_mutex_lock(&output->mutex);
            output->started = true;
            pthread_mutex_unlock(&output->mutex);
        }
    }
    if (status != noErr) {
        pthread_mutex_lock(&output->mutex);
        output->buffer_free[slot] = true;
        if (output->in_flight > 0) {
            output->in_flight -= 1;
        }
        output->failed = true;
        pthread_cond_broadcast(&output->cond);
        pthread_mutex_unlock(&output->mutex);
        pthread_mutex_unlock(&output->api_mutex);
        char msg[192];
        snprintf(msg, sizeof(msg), "Private meeting audio output failed (OSStatus %d)", (int)status);
        write_err(err_buf, err_cap, msg);
        return 2;
    }
    pthread_mutex_unlock(&output->api_mutex);
    return 0;
}

int yc_meeting_output_finish(void *handle, char *err_buf, size_t err_cap) {
    YCMeetingOutput *output = (YCMeetingOutput *)handle;
    if (!output) {
        return 0;
    }
    pthread_mutex_lock(&output->mutex);
    if (output->in_flight > 0 && !output->cancelled && !output->failed) {
        struct timespec deadline;
        meeting_output_wait_timeout(&deadline);
        (void)pthread_cond_timedwait(&output->cond, &output->mutex, &deadline);
    }
    if (output->cancelled) {
        pthread_mutex_unlock(&output->mutex);
        return 1;
    }
    if (output->failed) {
        pthread_mutex_unlock(&output->mutex);
        write_err(err_buf, err_cap, "Private meeting audio output stopped after a device error");
        return 2;
    }
    bool drained = output->in_flight == 0;
    pthread_mutex_unlock(&output->mutex);
    return drained ? 0 : 3;
}

void yc_meeting_output_cancel(void *handle) {
    YCMeetingOutput *output = (YCMeetingOutput *)handle;
    if (!output) {
        return;
    }
    pthread_mutex_lock(&output->mutex);
    output->cancelled = true;
    pthread_cond_broadcast(&output->cond);
    pthread_mutex_unlock(&output->mutex);

    pthread_mutex_lock(&output->api_mutex);
    if (output->queue != NULL) {
        AudioQueueStop(output->queue, true);
        AudioQueueReset(output->queue);
    }
    pthread_mutex_unlock(&output->api_mutex);
}

void yc_meeting_output_close(void *handle) {
    YCMeetingOutput *output = (YCMeetingOutput *)handle;
    if (!output) {
        return;
    }
    pthread_mutex_lock(&output->mutex);
    output->cancelled = true;
    pthread_cond_broadcast(&output->cond);
    pthread_mutex_unlock(&output->mutex);

    if (output->queue != NULL) {
        AudioQueueStop(output->queue, true);
        AudioQueueDispose(output->queue, true);
        output->queue = NULL;
    }
    pthread_cond_destroy(&output->cond);
    pthread_mutex_destroy(&output->mutex);
    pthread_mutex_destroy(&output->api_mutex);
    free(output);
}
