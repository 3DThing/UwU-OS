#!/bin/sh
set -eu
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -f "$tmp/test"; rmdir "$tmp"' EXIT
cc -Wall -Wextra -Werror test.c -o "$tmp/test" \
    -Wl,--wrap=polkit_agent_session_initiate,--wrap=polkit_agent_session_cancel,--wrap=polkit_agent_session_response \
    $(pkg-config --cflags --libs gtk+-3.0 polkit-agent-1)
G_DEBUG=fatal-criticals GTK_USE_PORTAL=0 timeout 15 "$tmp/test"
