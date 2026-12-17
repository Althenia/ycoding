#!/bin/sh
set -eu

pkill -f -- 'serve --hostname 127.0.0.1 --port 18190' || :
pkill -f -- 'planner-proxy.ts' || :
pkill -f -- 'llama-server .*--port 1808[123]' || :
pkill -f -- 'sherpa-onnx-online-websocket-server .*--port=18084' || :
sleep 1
! pgrep -f -- 'port 18190|planner-proxy.ts|llama-server .*--port 1808|--port=18084' >/dev/null
