#!/bin/sh
if [ "$3" = models ]; then
  printf '%s\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'gemini-4-neon    Gemini 4 Neon (High)'
  exit 0
fi
[ "$1" = --settings ] && [ "$3" = acp ] && [ "$4" = --disable-telemetry ] && [ "$5" = --include-default-customizations=false ] && [ "$#" -eq 5 ] || exit 9
case "$2" in
*'"modelProvider":""'*'"useG1Credits":false'*'"agentMode":""'*'"toolPermission":"strict"'*'"allowNonWorkspaceAccess":false'*'"deny":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"unsandboxed(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"ask":["mcp(*)"]'*) ;;
'{"modelProvider":"","useG1Credits":false}') ;;
*) exit 9 ;;
esac
marker_dir=$(dirname "$0")
case "$PWD" in */ycoding-antigravity-*) [ -d "$PWD" ] || exit 9 ;; *) exit 9 ;; esac
printf '%s\n' launched >> "$marker_dir/launches"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n -e 's/.*"id":\([0-9][0-9]*\).*/\1/p' -e 's/.*"id":\("[^"]*"\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}}}\n' "$id" ;;
  *'"method":"session/new"'*)
    case "$line" in
    *'Normal runner fixture instruction'*) printf '%s\n' assembled >> "$marker_dir/instructions" ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" ;;
  *'"method":"session/set_config_option"'*)
    case "$line" in
    *'"configId":"model"'*'"value":"gemini-4-neon"'*) thought=high ;;
    *'"configId":"thought_level"'*'"value":"low"'*) thought=low; printf '%s\n' low >> "$marker_dir/variant" ;;
    *) exit 9 ;;
    esac
    options=$(printf '[{"id":"model","name":"Model","type":"select","currentValue":"gemini-4-neon","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"}]},{"id":"thought_level","name":"Thought level","type":"select","currentValue":"%s","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]' "$thought")
    printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;
  *'"method":"session/close"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  *'"method":"session/prompt"'*)
    case "$line" in *'"text":"."'*|*'Current user request:\n."'*|*'\"text\":\".\"'*) ;; *) exit 9 ;; esac
    [ -f "$marker_dir/instructions" ] || exit 9
    printf '%s\n' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Antigravity "}}}}' \
      '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"fixture reply."}}}}'
    printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id" ;;
  *) exit 9 ;;
  esac
done
