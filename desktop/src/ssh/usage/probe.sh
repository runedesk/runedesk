# The whole command is read before Codex gets the rest of stdin.
{
exec 2>/dev/null
export LC_ALL=C
for dir in "$HOME/.local/bin" "$HOME/.npm-global/bin" "$HOME/.bun/bin" /usr/local/bin "$HOME"/.nvm/versions/node/*/bin; do
    if [ -d "$dir" ]; then PATH="$PATH:$dir"; fi
done
export PATH
file="$HOME/.claude/runedesk-usage"
settings="$HOME/.claude.json"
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
    settings=
fi

# Keep the JSON escapes for RuneDesk. Leave room in 4096 bytes for both
# accounts, the numbers and the handshake, even if a name is enormous.
account='
function account(tool, email, name,   pair, limit) {
    limit = 1800
    if (name == "") name = "null"
    pair = "[" email "," name "]"
    if (length(pair) > limit) pair = "[" email ",null]"
    if (email == "" || email == "\"\"" || length(pair) > limit) pair = "null"
    print tool, pair
}'

# Never run claude. Even "claude auth status" can renew the login and a
# timeout can then sign someone out. Before 2.1.40 it could ask the model.
# In the file Claude writes, only its own account starts at two spaces.
# A prompt cannot contain a literal newline, and a project is deeper in.
if [ -f "$settings" ]; then
    awk "$account"'
    function string_field(   s) {
        s = substr($0, index($0, ": ") + 2)
        sub(/,$/, "", s)
        if (s ~ /^"([^"\\]|\\.)*"$/) return s
    }
    NR == 1 && $0 != "{" { exit }
    /^  "oauthAccount": [{]$/ { inside = 1; next }
    !inside { next }
    /^  [}],?$/ {
        if (email != "") account("Claude", email, shared ? name : "")
        exit
    }
    /^    "emailAddress": / { email = string_field() }
    /^    "organizationName": / { name = string_field() }
    /^    "organizationType": "claude_(team|enterprise)",?$/ { shared = 1 }
    ' "$settings"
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
    [ "${#line}" -le 65536 ] || continue
    printf '%s\n' "$line" | awk "$account"'
function field(path, s) {
    if (path == ".result.account.type") chatgpt = (s == "chatgpt")
    if (path == ".result.account.email") email = "\"" s "\""
    if (path == ".result.account.workspaceName") name = "\"" s "\""
}
function reply() {
    value("", 0)
    if (!(".id" in number) || number[".id"] != 2) return
    space()
    if (rest != "" || object[".error"] || !chatgpt) email = ""
    account("Codex", email, name)
    exit
}
@limits@'
done
exit
}
