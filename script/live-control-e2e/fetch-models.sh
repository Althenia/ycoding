#!/bin/sh
set -eu

directory=${1:?Usage: fetch-models.sh <absolute model directory>}
mkdir -p "$directory"
cd "$directory"

hf=https://huggingface.co
gh=https://github.com/k2-fsa/sherpa-onnx/releases/download

fetch() {
  name=$1 sum=$2 url=$3
  if [ -f "$name" ] && printf '%s  %s\n' "$sum" "$name" | shasum -a 256 -c - >/dev/null 2>&1; then return 0; fi
  curl -fL --retry 5 --retry-delay 3 -C - -sS -o "$name.part" "$url"
  printf '%s  %s\n' "$sum" "$name.part" | shasum -a 256 -c - >/dev/null
  mv "$name.part" "$name"
}

fetch SmolLM2-1.7B-Instruct-Q4_K_M.gguf 77665ea4815999596525c636fbeb56ba8b080b46ae85efef4f0d986a139834d7 \
  "$hf/bartowski/SmolLM2-1.7B-Instruct-GGUF/resolve/main/SmolLM2-1.7B-Instruct-Q4_K_M.gguf"
fetch Qwen3-VL-2B-Instruct-Q8_0.gguf b7802e29f71a9e5b5e3f83f613df898a2204342dcea71a231ea501d481813c39 \
  "$hf/ggml-org/Qwen3-VL-2B-Instruct-GGUF/resolve/main/Qwen3-VL-2B-Instruct-Q8_0.gguf"
fetch mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf 69066c8f279ec85ff48ab4059f6ebba0d2932ca57667f2bbdac7d9805bca9e7b \
  "$hf/ggml-org/Qwen3-VL-2B-Instruct-GGUF/resolve/main/mmproj-Qwen3-VL-2B-Instruct-Q8_0.gguf"
fetch sherpa-onnx-streaming-zipformer-en-2023-06-26.tar.bz2 639e25b578e9e997131402199419c13a941f8e4e198e2da1ce57dbf5cf401282 \
  "$gh/asr-models/sherpa-onnx-streaming-zipformer-en-2023-06-26.tar.bz2"
fetch sherpa-onnx-v2.0.3-osx-arm64-shared.tar.bz2 14afb4ed15dc4f376c69be5a795039824e47f5ffcfc2488556f796ecaf420d07 \
  "$gh/v2.0.3/sherpa-onnx-v2.0.3-osx-arm64-shared.tar.bz2"
fetch silero_vad.onnx 9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6 \
  "$gh/asr-models/silero_vad.onnx"

[ -d sherpa-onnx-streaming-zipformer-en-2023-06-26 ] || tar -xjf sherpa-onnx-streaming-zipformer-en-2023-06-26.tar.bz2
[ -d sherpa-onnx-v2.0.3-osx-arm64-shared ] || tar -xjf sherpa-onnx-v2.0.3-osx-arm64-shared.tar.bz2
xattr -dr com.apple.quarantine sherpa-onnx-v2.0.3-osx-arm64-shared 2>/dev/null || :
mkdir -p sherpa-onnx-streaming-zipformer-en-2023-06-26/lib
cp sherpa-onnx-v2.0.3-osx-arm64-shared/lib/libsherpa-onnx-c-api.dylib sherpa-onnx-v2.0.3-osx-arm64-shared/lib/libonnxruntime.dylib \
  sherpa-onnx-streaming-zipformer-en-2023-06-26/lib/
