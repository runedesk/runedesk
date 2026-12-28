# The whole command is read before Codex gets the rest of stdin.
{
exec 2>/dev/null
export LC_ALL=C
for dir in "$HOME/.local/bin" "$HOME/.npm-global/bin" "$HOME/.bun/bin" /usr/local/bin "$HOME"/.nvm/versions/node/*/bin; do
    if [ -d "$dir" ]; then PATH="$PATH:$dir"; fi
done
export PATH
file="$HOME/.claude/runedesk-usage"
if [ -f "$file.sh" ] && [ ! -L "$file.sh" ]; then
    numbers=
    if [ -f "$file" ] && [ ! -L "$file" ]; then
        numbers=$(head -c 128 "$file" | awk 'END { if (NR == 1 && NF == 5 && length < 127 && /^[0-9. eE+-]+$/) print }')
    fi
    echo "A $numbers"
elif command -v claude >/dev/null; then
    echo C
else
    echo N
fi
[ "$1" = claude ] && exit 0
# Starting Codex where nobody has used it would only leave a folder behind.
[ -d "$HOME/.codex" ] || exit
codex=$(command -v codex) || exit
# An npm launcher looks for node beside it.
PATH="${codex%/*}:$PATH"
# macOS has no timeout, and an old BusyBox has one without -k.
timeout -k 1 1 true || exit
echo R
timeout -k 1 8 "$codex" app-server | while IFS= read -r line; do
    [ "${#line}" -le 65536 ] || break
    printf '%s\n' "$line" | awk '
@limits@'
done
exit
}
