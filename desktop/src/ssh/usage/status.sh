#!/bin/sh
# RuneDesk status line
# Previous: @previous@
# Command substitution removes final newlines. Keep them for the old command.
input=$(cat; printf x)
input=${input%x}
(
    umask 077
    export LC_ALL=C
    numbers=$(printf '%s' "$input" | awk -v claude=1 '
@limits@')
    [ -n "$numbers" ] || exit
    now=$(date +%s) || exit
    file="$HOME/.claude/runedesk-usage"
    part=$(mktemp "$file.XXXXXX") || exit
    trap 'rm -f "$part"' EXIT
    printf '%s %s\n' "$now" "$numbers" >"$part" && mv -f "$part" "$file"
) 2>/dev/null
if [ "$1" = pass ]; then printf '%s' "$input"; fi
