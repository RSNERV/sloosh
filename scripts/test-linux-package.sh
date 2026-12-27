#!/usr/bin/env bash
# Tests an installed Linux desktop package the way a person uses it: opens the
# app, creates a vault, turns on PIN, unlocks, approves a host for a command,
# and restarts after an upgrade. Everything lives in a temporary home.
#
# Install <package> first. Run as an ordinary user with passwordless sudo,
# which only reinstalls <package>. Screenshots go to <screenshot-directory>.

set -euo pipefail

[[ $# -eq 2 ]] || {
  echo "usage: $0 <installed .deb or .rpm> <screenshot-directory>" >&2
  exit 2
}
[[ "$(id -u)" -ne 0 ]] || {
  echo "run this as an ordinary user" >&2
  exit 2
}
if [[ -z "${SLOOSH_PACKAGE_TEST_SESSION:-}" ]]; then
  export SLOOSH_PACKAGE_TEST_SESSION=1
  exec xvfb-run -a -s "-screen 0 1000x700x24" dbus-run-session -- "$0" "$@"
fi

package="$(realpath -- "$1")"
mkdir -p "$2"
shots="$(cd -- "$2" && pwd -P)"
app_id=io.github.reisuzunami.sloosh
installed="/usr/lib/$app_id"
master_password=correct-horse
pin=246802

HOME="$(mktemp -d)"
export HOME XDG_RUNTIME_DIR="$HOME/run"
export GDK_BACKEND=x11 GSK_RENDERER=cairo LIBGL_ALWAYS_SOFTWARE=1
unset SLOOSH_HOME SLOOSH_SOCKET SLOOSH_LEASE WAYLAND_DISPLAY SSH_AUTH_SOCK
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME
mkdir -m 700 "$XDG_RUNTIME_DIR"
cd /

shot() { import -window root "$shots/$1.png" || true; }
ok() { echo "ok   $*"; }
fail() {
  echo "FAIL $*" >&2
  shot failure
  sed 's/^/daemon: /' "$HOME/.sloosh/daemon.log" >&2 2>/dev/null || true
  exit 1
}
cleanup() {
  pkill -u "$(id -u)" -x Sloosh || true
  pkill -u "$(id -u)" -x slooshd || true
  pkill -u "$(id -u)" -x sloosh-approval || true
  [[ -z "${sshd_pid:-}" ]] || kill "$sshd_pid" || true
  rm -rf "$HOME"
} 2>/dev/null
trap cleanup EXIT

# Retry a check for up to 20 seconds.
eventually() {
  local what="$1"
  shift
  for _ in {1..200}; do
    if "$@" >/dev/null 2>&1; then
      ok "$what"
      return
    fi
    sleep 0.1
  done
  fail "$what"
}
running() { pgrep -u "$(id -u)" -x "$1"; }
runs_installed() { [[ "$(readlink "/proc/$(running "$1")/exe")" == "$installed/$1" ]]; }
changed() { [[ -n "$(running "$1")" && "$(running "$1")" != "$2" ]]; }
closed() { ! running sloosh-approval; }
pin_enrolled() { [[ -s "$HOME/.sloosh/approval-pin.json" ]]; }

focus() {
  local window
  for _ in {1..200}; do
    window="$(xdotool search --onlyvisible --class "^$1\$" 2>/dev/null | tail -n 1)" || true
    if [[ -n "$window" ]] && xdotool windowactivate --sync "$window" 2>/dev/null; then
      sleep 1
      return
    fi
    sleep 0.1
  done
  fail "no window $1"
}
focus_app() { focus "$app_id"; }
focus_helper() { focus "$app_id.approval"; }
press() { xdotool key --delay 80 "$@"; }
enter() { xdotool type --delay 40 "$1"; }

openbox >/dev/null 2>&1 &
printf keyring | gnome-keyring-daemon --unlock --components=secrets >/dev/null
sleep 1

echo "== First run"
gtk4-launch "$app_id.desktop"
focus_app
eventually "the desktop entry opens the installed app" runs_installed Sloosh
eventually "the app starts the installed daemon" runs_installed slooshd
grep -Eq '^Max core file size +0 +0 ' "/proc/$(running Sloosh)/limits" ||
  fail "the app allows core dumps"
grep -Eq '^Max core file size +0 +0 ' "/proc/$(running slooshd)/limits" ||
  fail "the daemon allows core dumps"
ok "core dumps are off"
shot 1-first-run
press Tab Return
focus_helper
enter "$master_password"
press Tab
enter "$master_password"
press Return
eventually "the vault is created" test -s "$HOME/.sloosh/vault"
eventually "the helper closes" closed

echo "== PIN"
focus_app
press Tab Tab Return
focus_helper
enter "$master_password"
press Return
sleep 3
focus_helper
enter "$pin"
press Tab
enter "$pin"
press Return
eventually "PIN is stored in the keyring" pin_enrolled
eventually "the helper closes" closed
sleep 2
focus_app
shot 2-pin-on

echo "== Approval"
mkdir -m 700 "$HOME/ssh"
ssh-keygen -q -t ed25519 -N '' -f "$HOME/ssh/host"
ssh-keygen -q -t ed25519 -N '' -f "$HOME/ssh/user"
"$(command -v sshd || echo /usr/sbin/sshd)" -D -e -f /dev/null -p 2222 \
  -h "$HOME/ssh/host" -o ListenAddress=127.0.0.1 -o PidFile=none -o UsePAM=no \
  -o StrictModes=no -o "AuthorizedKeysFile=$HOME/ssh/user.pub" \
  2>"$shots/sshd.log" &
sshd_pid=$!
echo "[127.0.0.1]:2222 $(cut -d ' ' -f 1,2 "$HOME/ssh/host.pub")" \
  >"$HOME/.sloosh/known_hosts"
chmod 600 "$HOME/.sloosh/known_hosts"

sloosh host add web --hostname 127.0.0.1 --port 2222 --user "$(id -un)" \
  --auth key-file --key-file "$HOME/ssh/user" </dev/null &
add=$!
focus_helper
shot 3-add-host
enter "$master_password"
press Return
wait "$add" || fail "adding a host"
ok "a host is added"

sloosh request web </dev/null &
request=$!
focus_helper
shot 4-approve
enter "$pin"
press Return
wait "$request" || fail "requesting access"
output="$(sloosh run web 'echo remote-$((40 + 2))' </dev/null)" || fail "running a command"
[[ "$output" == *remote-42* ]] || fail "unexpected command output: $output"
ok "an approved command runs over SSH"

echo "== Upgrade"
app="$(running Sloosh)"
daemon="$(running slooshd)"
case "$package" in
  *.deb) sudo -n dpkg -i "$package" >/dev/null ;;
  # Fedora's plain rpm refuses unsigned packages; dnf accepts a local file.
  *.rpm) sudo -n dnf reinstall -y "$package" >/dev/null ;;
esac
sleep 4
[[ "$(running slooshd)" == "$daemon" ]] || fail "the upgrade stopped the daemon"
if refusal="$(sloosh status 2>&1)"; then
  fail "the CLI accepted a replaced daemon"
fi
[[ "$refusal" == *"replaced or removed"* ]] || fail "unclear refusal: $refusal"
ok "the CLI says the daemon was replaced"

# Positions are relative to the app's 560x420 window.
click_app() {
  focus_app
  xdotool mousemove --window "$(xdotool getactivewindow)" "$1" "$2"
  sleep 0.3
  xdotool click 1
  sleep 1
}
shot 5-updated
click_app 480 24
shot 6-confirm
[[ "$(running slooshd)" == "$daemon" && "$(running Sloosh)" == "$app" ]] ||
  fail "the app restarted without asking"
ok "the app asks before restarting"
click_app 500 24
eventually "the app restarts" changed Sloosh "$app"
eventually "the daemon restarts" changed slooshd "$daemon"
eventually "the new app is the installed one" runs_installed Sloosh
eventually "the new daemon is the installed one" runs_installed slooshd

sleep 2
click_app 191 269
focus_helper
shot 7-unlock
enter "$pin"
eventually "the helper takes the PIN" closed
sleep 3
focus_app
shot 8-unlocked
sloosh status >/dev/null || fail "the CLI refuses the new daemon"
ok "the CLI uses the new daemon"
echo "all package checks passed"
