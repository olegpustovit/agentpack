#!/bin/sh
if [ "$1" = --version ]; then printf '%s\n' '2.1.296'; exit 0; fi
case "$HOME" in */probe-diagnostics/*) ;; *) exit 127 ;; esac
[ -z "$ANTHROPIC_API_KEY" ] || exit 127
case "$*" in
  *'plugin list --json') printf '%s\n' '[{"id":"agentpack-bundle"},{"id":"agentpack-bundle"}]' ;;
  *'plugin details agentpack-bundle@fixture') printf '%s\n' ''; exit 0 ;;
  '-p '*'--strict-mcp-config --settings '*disableAllHooks*) printf '%s\n' ''; exit 1 ;;
  *) exit 127 ;;
esac
