#import "macos.m"
#import "speech.m"
#import <assert.h>

static int32_t drain(void *synth, int16_t frames[][FrameSamples], int capacity, double seconds) {
    int32_t count = 0;
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (NSDate.date.timeIntervalSince1970 < deadline.timeIntervalSince1970) {
        int16_t frame[FrameSamples];
        int32_t read = yc_tts_read(synth, frame);
        if (read == 1) {
            if (count < capacity) memcpy(frames[count], frame, sizeof frame);
            count++;
        } else if (read == -1) {
            return count;
        } else {
            assert(read == 0);
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.005]];
        }
    }
    return -count;
}

static int compare(const void *left, const void *right) {
    double a = *(const double *)left, b = *(const double *)right;
    return (a > b) - (a < b);
}

int main(void) {
    @autoreleasepool {
        char error[512] = {0};
        void *synth = yc_tts_open(NULL, "en-US", error, sizeof error);
        assert(synth);
        static int16_t rendered[1500][FrameSamples];
        yc_tts_speak(synth, "The parallel jobs slider is highlighted in build settings.");
        int32_t frames = drain(synth, rendered, 1500, 20);
        assert(frames > 50);
        int peak = 0;
        for (int i = 0; i < frames; i++) for (int j = 0; j < FrameSamples; j++) peak = MAX(peak, abs(rendered[i][j]));
        assert(peak > 1000);

        yc_tts_speak(synth, "This sentence is cancelled before it finishes speaking.");
        int16_t frame[FrameSamples];
        while (yc_tts_read(synth, frame) != 1) [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.005]];
        yc_tts_cancel(synth);
        assert(yc_tts_read(synth, frame) == -1);
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.5]];
        assert(yc_tts_read(synth, frame) == -1);

        yc_tts_speak(synth, "Nobody services the main loop for this one.");
        usleep(5100000);
        assert(yc_tts_read(synth, frame) == -2);
        yc_tts_close(synth);

        YCVoiceAudio *audio = [YCVoiceAudio new];
        audio->cursor = [YCVoiceCursor new];
        audio->engine = [AVAudioEngine new];
        audio->player = [AVAudioPlayerNode new];
        audio->renderFormat = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:1];
        [audio->engine attachNode:audio->player];
        [audio->engine connect:audio->player to:audio->engine.mainMixerNode format:audio->renderFormat];
        audio->engine.mainMixerNode.outputVolume = 0;
        assert([audio->engine startAndReturnError:nil]);
        void *handle = (__bridge void *)audio;
        enum { Runs = 60 };
        double latencies[Runs];
        for (int run = 0; run < Runs; run++) {
            for (int i = 0; i < MaxBuffers; i++) assert(yc_voice_play(handle, rendered[i], FrameSamples));
            [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.06]];
            assert(audio->player.isPlaying);
            CFAbsoluteTime onset = CFAbsoluteTimeGetCurrent();
            yc_voice_interrupt(handle);
            latencies[run] = (CFAbsoluteTimeGetCurrent() - onset) * 1000;
            assert(!audio->player.isPlaying);
        }
        qsort(latencies, Runs, sizeof(double), compare);
        double p95 = latencies[Runs * 95 / 100 - 1];
        printf("playback_cut_ms p50=%.3f p95=%.3f max=%.3f n=%d\n", latencies[Runs / 2], p95, latencies[Runs - 1], Runs);
        assert(p95 < 100);
        [audio close];
        printf("4 native system-voice render, cancel, stall and playback-cut checks passed (%d frames, peak %d)\n", frames, peak);
    }
}
