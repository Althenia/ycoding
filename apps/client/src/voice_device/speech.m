#import <AVFoundation/AVFoundation.h>
#import <dlfcn.h>
#import <os/lock.h>
#import <stdint.h>
#import <string.h>

enum { SpeechFrame = 480, SpeechSampleRate = 48000, SynthFrames = 3000 };

static void copy_message(char *buffer, size_t length, const char *message) {
    if (buffer && length) snprintf(buffer, length, "%s", message);
}

bool yc_speech_os_at_least(int32_t major) {
    @autoreleasepool {
        NSOperatingSystemVersion version = {major, 0, 0};
        return [NSProcessInfo.processInfo isOperatingSystemAtLeastVersion:version];
    }
}

typedef struct { const char *encoder, *decoder, *joiner; } SherpaTransducer;
typedef struct { const char *encoder, *decoder; } SherpaParaformer;
typedef struct { const char *model; } SherpaModelPath;
typedef struct {
    SherpaTransducer transducer;
    SherpaParaformer paraformer;
    SherpaModelPath zipformer2_ctc;
    const char *tokens;
    int32_t num_threads;
    const char *provider;
    int32_t debug;
    const char *model_type, *modeling_unit, *bpe_vocab, *tokens_buf;
    int32_t tokens_buf_size;
    SherpaModelPath nemo_ctc, t_one_ctc;
} SherpaModel;
typedef struct { int32_t sample_rate, feature_dim; } SherpaFeature;
typedef struct { const char *graph; int32_t max_active; } SherpaFst;
typedef struct { const char *dict_dir, *lexicon, *rule_fsts; } SherpaHomophones;
typedef struct {
    SherpaFeature feat_config;
    SherpaModel model_config;
    const char *decoding_method;
    int32_t max_active_paths, enable_endpoint;
    float rule1_min_trailing_silence, rule2_min_trailing_silence, rule3_min_utterance_length;
    const char *hotwords_file;
    float hotwords_score;
    SherpaFst ctc_fst_decoder_config;
    const char *rule_fsts, *rule_fars;
    float blank_penalty;
    const char *hotwords_buf;
    int32_t hotwords_buf_size;
    SherpaHomophones hr;
} SherpaConfig;
typedef struct { const char *text; } SherpaResult;

typedef struct {
    const void *recognizer, *stream;
    const void *(*create_stream)(const void *);
    void (*destroy_recognizer)(const void *), (*destroy_stream)(const void *);
    void (*accept)(const void *, int32_t, const float *, int32_t);
    int32_t (*ready)(const void *, const void *), (*endpoint)(const void *, const void *);
    void (*decode)(const void *, const void *), (*reset)(const void *, const void *);
    const SherpaResult *(*result)(const void *, const void *);
    void (*destroy_result)(const SherpaResult *);
    char last[1024];
} YCSherpa;

void *yc_sherpa_open(const char *library, const char *encoder, const char *decoder, const char *joiner, const char *tokens, char *error, size_t length) {
    void *lib = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (!lib) {
        copy_message(error, length, "The sherpa-onnx library could not be loaded. Place sherpa-onnx 2.0.x beside the live_control.speech.local_model model.");
        return NULL;
    }
    const char *(*version)(void) = dlsym(lib, "SherpaOnnxGetVersionStr");
    const char *found = version ? version() : "unknown";
    if (strncmp(found, "2.0.", 4) != 0) {
        char message[256];
        snprintf(message, sizeof message, "sherpa-onnx %s is not supported. Install sherpa-onnx 2.0.x.", found);
        copy_message(error, length, message);
        return NULL;
    }
    YCSherpa *sherpa = calloc(1, sizeof *sherpa);
    const void *(*create)(const SherpaConfig *) = dlsym(lib, "SherpaOnnxCreateOnlineRecognizer");
    sherpa->create_stream = dlsym(lib, "SherpaOnnxCreateOnlineStream");
    sherpa->destroy_recognizer = dlsym(lib, "SherpaOnnxDestroyOnlineRecognizer");
    sherpa->destroy_stream = dlsym(lib, "SherpaOnnxDestroyOnlineStream");
    sherpa->accept = dlsym(lib, "SherpaOnnxOnlineStreamAcceptWaveform");
    sherpa->ready = dlsym(lib, "SherpaOnnxIsOnlineStreamReady");
    sherpa->endpoint = dlsym(lib, "SherpaOnnxOnlineStreamIsEndpoint");
    sherpa->decode = dlsym(lib, "SherpaOnnxDecodeOnlineStream");
    sherpa->reset = dlsym(lib, "SherpaOnnxOnlineStreamReset");
    sherpa->result = dlsym(lib, "SherpaOnnxGetOnlineStreamResult");
    sherpa->destroy_result = dlsym(lib, "SherpaOnnxDestroyOnlineRecognizerResult");
    if (!create || !sherpa->create_stream || !sherpa->destroy_recognizer || !sherpa->destroy_stream || !sherpa->accept || !sherpa->ready || !sherpa->endpoint || !sherpa->decode || !sherpa->reset || !sherpa->result || !sherpa->destroy_result) {
        free(sherpa);
        copy_message(error, length, "The sherpa-onnx library lacks the streaming recognizer API.");
        return NULL;
    }
    SherpaConfig config;
    memset(&config, 0, sizeof config);
    config.feat_config.sample_rate = 16000;
    config.feat_config.feature_dim = 80;
    config.model_config.transducer = (SherpaTransducer){encoder, decoder, joiner};
    config.model_config.tokens = tokens;
    config.model_config.num_threads = 1;
    config.model_config.provider = "cpu";
    config.decoding_method = "greedy_search";
    config.enable_endpoint = 1;
    config.rule1_min_trailing_silence = 2.4f;
    config.rule2_min_trailing_silence = 0.8f;
    config.rule3_min_utterance_length = 20.0f;
    sherpa->recognizer = create(&config);
    if (!sherpa->recognizer) {
        free(sherpa);
        copy_message(error, length, "sherpa-onnx rejected the streaming model. Check live_control.speech.local_model.");
        return NULL;
    }
    sherpa->stream = sherpa->create_stream(sherpa->recognizer);
    return sherpa;
}

bool yc_sherpa_accept(void *handle, const int16_t *samples, uint32_t count) {
    YCSherpa *sherpa = handle;
    float converted[SpeechFrame];
    if (count > SpeechFrame) return false;
    for (uint32_t i = 0; i < count; i++) converted[i] = samples[i] / 32768.0f;
    sherpa->accept(sherpa->stream, SpeechSampleRate, converted, (int32_t)count);
    while (sherpa->ready(sherpa->recognizer, sherpa->stream)) sherpa->decode(sherpa->recognizer, sherpa->stream);
    return true;
}

int32_t yc_sherpa_poll(void *handle, char *text, size_t length) {
    YCSherpa *sherpa = handle;
    const SherpaResult *result = sherpa->result(sherpa->recognizer, sherpa->stream);
    copy_message(text, length, result->text ? result->text : "");
    sherpa->destroy_result(result);
    if (sherpa->endpoint(sherpa->recognizer, sherpa->stream)) {
        sherpa->reset(sherpa->recognizer, sherpa->stream);
        sherpa->last[0] = 0;
        return text[0] ? 2 : 0;
    }
    if (strcmp(text, sherpa->last) == 0) return 0;
    copy_message(sherpa->last, sizeof sherpa->last, text);
    return 1;
}

void yc_sherpa_close(void *handle) {
    YCSherpa *sherpa = handle;
    sherpa->destroy_stream(sherpa->stream);
    sherpa->destroy_recognizer(sherpa->recognizer);
    free(sherpa);
}

@interface YCSynth : NSObject {
@public
    float speed;
    AVSpeechSynthesizer *synthesizer;
    AVSpeechSynthesisVoice *voice;
    AVAudioFormat *wire;
    AVAudioConverter *converter;
    os_unfair_lock lock;
    uint64_t generation;
    uint64_t finished;
    uint64_t rendered;
    CFAbsoluteTime requested;
    uint64_t head, tail;
    size_t partial;
    int16_t pending[SpeechFrame];
    int16_t frames[SynthFrames][SpeechFrame];
}
@end
@implementation YCSynth
@end

static void synth_append(YCSynth *synth, uint64_t generation, const int16_t *samples, size_t count) {
    os_unfair_lock_lock(&synth->lock);
    if (generation == synth->generation) synth->rendered = generation;
    while (generation == synth->generation && count) {
        size_t take = MIN(count, SpeechFrame - synth->partial);
        memcpy(synth->pending + synth->partial, samples, take * sizeof(int16_t));
        synth->partial += take;
        samples += take;
        count -= take;
        if (synth->partial < SpeechFrame) break;
        if (synth->tail - synth->head < SynthFrames) {
            memcpy(synth->frames[synth->tail % SynthFrames], synth->pending, sizeof synth->pending);
            synth->tail++;
        }
        synth->partial = 0;
    }
    os_unfair_lock_unlock(&synth->lock);
}

static void synth_finish(YCSynth *synth, uint64_t generation) {
    os_unfair_lock_lock(&synth->lock);
    if (generation == synth->generation) {
        if (synth->partial && synth->tail - synth->head < SynthFrames) {
            memset(synth->pending + synth->partial, 0, (SpeechFrame - synth->partial) * sizeof(int16_t));
            memcpy(synth->frames[synth->tail % SynthFrames], synth->pending, sizeof synth->pending);
            synth->tail++;
        }
        synth->partial = 0;
        synth->finished = generation;
    }
    os_unfair_lock_unlock(&synth->lock);
}

void *yc_tts_open(const char *identifier, const char *language, char *error, size_t length) {
    @autoreleasepool {
        AVSpeechSynthesisVoice *voice = identifier ? [AVSpeechSynthesisVoice voiceWithIdentifier:@(identifier)] : [AVSpeechSynthesisVoice voiceWithLanguage:(language[0] ? @(language) : nil)];
        if (!voice) {
            copy_message(error, length, "No installed system voice matches the live-control voice or language. Install one in System Settings > Accessibility > Spoken Content, or choose silent output.");
            return NULL;
        }
        YCSynth *synth = [YCSynth new];
        synth->synthesizer = [AVSpeechSynthesizer new];
        synth->voice = voice;
        synth->speed = 1;
        synth->wire = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatInt16 sampleRate:SpeechSampleRate channels:1 interleaved:NO];
        synth->lock = OS_UNFAIR_LOCK_INIT;
        synth->generation = 1;
        synth->finished = 1;
        return (__bridge_retained void *)synth;
    }
}

void yc_tts_rate(void *handle, float rate) {
    YCSynth *synth = (__bridge YCSynth *)handle;
    synth->speed = rate;
}

bool yc_tts_speak(void *handle, const char *text) {
    @autoreleasepool {
        YCSynth *synth = (__bridge YCSynth *)handle;
        AVSpeechUtterance *utterance = [AVSpeechUtterance speechUtteranceWithString:@(text)];
        utterance.voice = synth->voice;
        utterance.rate = AVSpeechUtteranceDefaultSpeechRate * synth->speed;
        os_unfair_lock_lock(&synth->lock);
        uint64_t generation = ++synth->generation;
        synth->requested = CFAbsoluteTimeGetCurrent();
        os_unfair_lock_unlock(&synth->lock);
        __weak YCSynth *weakSynth = synth;
        [synth->synthesizer writeUtterance:utterance toBufferCallback:^(AVAudioBuffer *buffer) {
            YCSynth *active = weakSynth;
            if (!active) return;
            AVAudioPCMBuffer *pcm = (AVAudioPCMBuffer *)buffer;
            if (![pcm isKindOfClass:AVAudioPCMBuffer.class] || pcm.frameLength == 0) {
                synth_finish(active, generation);
                return;
            }
            if (!active->converter || ![active->converter.inputFormat isEqual:pcm.format]) {
                active->converter = [[AVAudioConverter alloc] initFromFormat:pcm.format toFormat:active->wire];
            }
            AVAudioFrameCount capacity = (AVAudioFrameCount)((double)pcm.frameLength * SpeechSampleRate / pcm.format.sampleRate) + 64;
            AVAudioPCMBuffer *converted = [[AVAudioPCMBuffer alloc] initWithPCMFormat:active->wire frameCapacity:capacity];
            __block BOOL supplied = NO;
            [active->converter convertToBuffer:converted error:nil withInputFromBlock:^AVAudioBuffer *(__unused AVAudioPacketCount packets, AVAudioConverterInputStatus *status) {
                if (supplied) {
                    *status = AVAudioConverterInputStatus_NoDataNow;
                    return nil;
                }
                supplied = YES;
                *status = AVAudioConverterInputStatus_HaveData;
                return pcm;
            }];
            synth_append(active, generation, converted.int16ChannelData[0], converted.frameLength);
        }];
        return true;
    }
}

int32_t yc_tts_read(void *handle, int16_t *samples) {
    YCSynth *synth = (__bridge YCSynth *)handle;
    os_unfair_lock_lock(&synth->lock);
    int32_t result = 0;
    if (synth->head != synth->tail) {
        memcpy(samples, synth->frames[synth->head % SynthFrames], sizeof synth->pending);
        synth->head++;
        result = 1;
    } else if (synth->finished == synth->generation) {
        result = -1;
    } else if (synth->rendered != synth->generation && CFAbsoluteTimeGetCurrent() - synth->requested > 5.0) {
        result = -2;
    }
    os_unfair_lock_unlock(&synth->lock);
    return result;
}

void yc_tts_cancel(void *handle) {
    @autoreleasepool {
        YCSynth *synth = (__bridge YCSynth *)handle;
        os_unfair_lock_lock(&synth->lock);
        synth->finished = ++synth->generation;
        synth->head = synth->tail;
        synth->partial = 0;
        os_unfair_lock_unlock(&synth->lock);
        [synth->synthesizer stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
    }
}

void yc_tts_close(void *handle) {
    @autoreleasepool {
        YCSynth *synth = (__bridge_transfer YCSynth *)handle;
        yc_tts_cancel((__bridge void *)synth);
    }
}
