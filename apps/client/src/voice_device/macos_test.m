#import "macos.m"
#import <assert.h>

int main(void) {
    @autoreleasepool {
        YCVoiceAudio *audio = [YCVoiceAudio new];
        void *handle = (__bridge void *)audio;
        int16_t pcm[FrameSamples], frame[FrameSamples];
        for (int i = 0; i < FrameSamples; i++) pcm[i] = -240 + i;
        capture(audio, pcm, 221, 0);
        assert(!yc_voice_read(handle, frame));
        capture(audio, pcm + 221, FrameSamples - 221, 0);
        assert(yc_voice_read(handle, frame));
        assert(memcmp(frame, pcm, sizeof(frame)) == 0);

        capture(audio, pcm, FrameSamples, 0);
        capture(audio, pcm, 420, 0);
        yc_voice_mute(handle, true);
        capture(audio, pcm, FrameSamples, 0);
        capture(audio, pcm, FrameSamples, atomic_load(&audio->gate));
        assert(!yc_voice_read(handle, frame));
        yc_voice_mute(handle, false);
        capture(audio, pcm, 420, atomic_load(&audio->gate));
        assert(!yc_voice_read(handle, frame));
        capture(audio, pcm + 420, FrameSamples - 420, atomic_load(&audio->gate));
        assert(yc_voice_read(handle, frame));
        assert(memcmp(frame, pcm, sizeof(frame)) == 0);

        for (int i = 0; i < CaptureSlots; i++) capture(audio, pcm, FrameSamples, atomic_load(&audio->gate));
        assert(!atomic_load(&audio->lost));
        capture(audio, pcm, FrameSamples, atomic_load(&audio->gate));
        assert(atomic_load(&audio->lost));
        for (int i = 0; i < CaptureSlots; i++) assert(yc_voice_read(handle, frame));
        assert(!yc_voice_read(handle, frame));

        audio->cursor = [YCVoiceCursor new];
        YCVoiceCursor *discarded = audio->cursor;
        complete(discarded, FrameSamples);
        complete(discarded, 17);
        assert(yc_voice_interrupt(handle) == FrameSamples + 17);
        complete(discarded, FrameSamples);
        assert(atomic_load(&discarded->played) == (Frozen | (FrameSamples + 17)));
        assert(yc_voice_played(handle) == 0);
        complete(audio->cursor, FrameSamples);
        assert(yc_voice_played(handle) == FrameSamples);
        YCVoiceAudio *converted = [YCVoiceAudio new];
        AVAudioFormat *stereo = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:2];
        AVAudioPCMBuffer *input = [[AVAudioPCMBuffer alloc] initWithPCMFormat:stereo frameCapacity:960];
        input.frameLength = 960;
        for (int i = 0; i < 960; i++) {
            input.floatChannelData[0][i] = 0.25;
            input.floatChannelData[1][i] = 0.125;
        }
        AVAudioNodeTapBlock tap = make_capture_tap(converted, stereo);
        assert(tap);
        AVAudioTime *time = [AVAudioTime timeWithSampleTime:0 atRate:48000];
        for (int i = 0; i < 6; i++) tap(input, time);
        assert(!atomic_load(&converted->lost));
        unsigned frames = 0;
        while (yc_voice_read((__bridge void *)converted, frame)) {
            assert(frame[FrameSamples / 2] > 4000 && frame[FrameSamples / 2] < 9500);
            frames++;
        }
        assert(frames >= 5 && frames <= 6);
        YCVoiceAudio *live = [YCVoiceAudio new];
        live->slots = LiveSlots;
        live->keepOldest = YES;
        for (int i = 0; i < LiveSlots + 5; i++) {
            pcm[0] = (int16_t)i;
            capture(live, pcm, FrameSamples, 0);
        }
        assert(!atomic_load(&live->lost));
        assert(atomic_load(&live->dropped) == 5);
        for (int i = 0; i < LiveSlots; i++) {
            assert(yc_voice_read((__bridge void *)live, frame));
            assert(frame[0] == i);
        }
        assert(!yc_voice_read((__bridge void *)live, frame));

        static int calls = 0;
        static BOOL allowVoiceProcessing = NO;
        static BOOL allowStandard = NO;
        YCVoiceEngineAttempt fakeAttempt = ^BOOL(YCVoiceAudio *target, double rate, AVAudioFrameCount ioFrames, BOOL voiceProcessing) {
            (void)target;
            (void)rate;
            (void)ioFrames;
            calls++;
            return voiceProcessing ? allowVoiceProcessing : allowStandard;
        };

        calls = 0;
        allowVoiceProcessing = YES;
        allowStandard = NO;
        assert(open_engine_with_fallback(live, 24000, 512, fakeAttempt));
        assert(calls == 1);

        calls = 0;
        allowVoiceProcessing = NO;
        allowStandard = YES;
        assert(open_engine_with_fallback(live, 24000, 512, fakeAttempt));
        assert(calls == 2);

        calls = 0;
        allowVoiceProcessing = NO;
        allowStandard = NO;
        assert(!open_engine_with_fallback(live, 24000, 512, fakeAttempt));
        assert(calls == 2);

        yc_voice_prefer_output("ycoding-test-no-such-device");
        AudioObjectID device = kAudioObjectUnknown;
        assert(!resolve_output(&device));
        yc_voice_prefer_output(NULL);
        assert(resolve_output(&device));
        assert(device == kAudioObjectUnknown);
        puts("8 native synthetic capture, conversion, cursor, oldest-first, fallback and output checks passed");
    }
}
