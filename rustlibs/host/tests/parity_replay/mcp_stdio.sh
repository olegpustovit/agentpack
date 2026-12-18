#!/bin/sh
while IFS= read -r line; do
    case "$line" in
        *'"id":'*) id=${line#*'"id":'}; id=${id%%[!0-9]*} ;;
        *) continue ;;
    esac
    case "$line" in
        *'"method":"initialize"'*) result='{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"stdio-fixture","version":"1"}}' ;;
        *'"method":"tools/list"'*) result='{"tools":[{"name":"ping","description":"Ping","inputSchema":{"type":"object"}}]}' ;;
        *'"method":"tools/call"'*'"name":"ping"'*) result='{"content":[{"type":"text","text":"pong"}]}' ;;
        *) exit 1 ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
