#!/usr/bin/env bash
# Runs a command while an OpenSSH server for this account listens on loopback.
# It lets a new key in, so run it only on a disposable machine.
set -euo pipefail

export RUNEDESK_SSHD_PORT=2222 USER=${USER:-$(id -un)}
folder=$(mktemp -d)
export RUNEDESK_SSHD_KEY=$folder/key
ssh-keygen -q -t ed25519 -N '' -f "$folder/host"
ssh-keygen -q -t ed25519 -N '' -f "$folder/key"
cat > "$folder/config" <<CONFIG
ListenAddress 127.0.0.1
Port $RUNEDESK_SSHD_PORT
HostKey $folder/host
AuthorizedKeysFile $folder/key.pub
PasswordAuthentication no
KbdInteractiveAuthentication no
# The folder is in /tmp, which others may write to.
StrictModes no
UsePAM no
PidFile none
Subsystem sftp internal-sftp
# Scripts beside the shell must not care what else there is.
SetEnv l=1 p=1 f=1 s=1 n=1 q=1 a=1
CONFIG

/usr/sbin/sshd -D -f "$folder/config" -E "$folder/log" &
server=$!
trap 'kill "$server" 2>/dev/null || true; rm -rf "$folder"' EXIT
for _ in $(seq 50); do
    if (: < "/dev/tcp/127.0.0.1/$RUNEDESK_SSHD_PORT") 2>/dev/null; then
        "$@" && exit 0
        cat "$folder/log"
        exit 1
    fi
    sleep 0.1
done
cat "$folder/log"
echo "The server did not start"
exit 1
