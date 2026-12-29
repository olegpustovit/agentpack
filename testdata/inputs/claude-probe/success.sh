#!/bin/sh
if [ "$1" = --version ]; then printf '%s\n' '2.1.296 (Claude Code)'; exit; fi
case "$HOME" in */probe-diagnostics/*) ;; *) exit 127 ;; esac
[ -z "$ANTHROPIC_API_KEY" ] || exit 127
case "$*" in
  *'plugin list --json') printf '%s\n' '[{"id":"agentpack-bundle@fixture","enabled":true}]' ;;
  *'plugin details agentpack-bundle@fixture') printf '%s\n' 'Skills (1) fixture' ;;
  '-p '*'--strict-mcp-config --settings '*disableAllHooks*) printf '%s\n' '{"type":"system","subtype":"init","skills":["agentpack-bundle:fixture"],"apiKeySource":"none"}'; exit 1 ;;
  *) exit 127 ;;
esac
