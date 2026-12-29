#!/bin/sh
if [ "$1" = --version ]; then printf '%s\n' '2.1.295'; exit 0; fi
case "$HOME" in */probe-diagnostics/*) ;; *) exit 127 ;; esac
[ -z "$ANTHROPIC_API_KEY" ] || exit 127
case "$*" in
  *'plugin list --json') printf '%s\n' '[{"id":"unrelated"},{"id":"agentpack-bundle@fixture","enabled":null}]' ;;
  *'plugin details agentpack-bundle@fixture') printf '%s\n' 'Skills (0)
Agents (1) helper'; exit 0 ;;
  '-p '*'--strict-mcp-config --settings '*disableAllHooks*) printf '%s\n' ''; exit 1 ;;
  *) exit 127 ;;
esac
