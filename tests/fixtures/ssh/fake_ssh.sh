#!/bin/sh
# A fake `ssh` for tests: no network. It accepts ssh's option syntax,
# ignores the options and the destination, and runs the remote command
# locally with sh, the way a remote login shell would, in a fake "box home".
#
#   FAKE_SSH_HOME  the box user's home (cwd and $HOME of the remote command)
#   FAKE_SSH_PATH  the fakes' dir; PATH is this plus /usr/bin:/bin only
#   FAKE_SSH_SYS   the system's dirs, instead of /usr/bin:/bin
#   FAKE_SSH_LOG   every call is appended here, one line each
#
# A destination starting with "down" fails like an unreachable host (255).
# `-O <ctl>` control commands (check, forward, cancel, exit) succeed.
dest=""; ctl=""; fwd=""
while [ $# -gt 0 ]; do
  case "$1" in
    --) shift; [ -n "$dest" ] && break; continue;;
    -O) ctl="$2"; shift 2;;
    -L) fwd="$2"; shift 2;;
    -o|-p|-l|-i|-F|-S|-R|-D|-E|-b|-c|-e|-I|-J|-m|-Q|-w|-W|-B) shift 2;;
    -*) shift;;
    *) if [ -z "$dest" ]; then dest="$1"; shift; else break; fi;;
  esac
done
if [ -n "$FAKE_SSH_LOG" ]; then
  printf 'dest=%s ctl=%s fwd=%s cmd=%s\n' "$dest" "$ctl" "$fwd" "$*" >> "$FAKE_SSH_LOG"
fi
case "$dest" in
  "") echo "usage: ssh destination [command]" >&2; exit 255;;
  down*) echo "ssh: connect to host $dest port 22: Connection refused" >&2; exit 255;;
esac
[ -n "$ctl" ] && exit 0
[ $# -eq 0 ] && exit 0
home="${FAKE_SSH_HOME:-$HOME}"
mkdir -p "$home"
cd "$home" || exit 255
# A hermetic PATH: the fakes, then only the system's own dirs, so a real
# `claude` or `codex` on this machine is never found.
HOME="$home" PATH="${FAKE_SSH_PATH:+$FAKE_SSH_PATH:}${FAKE_SSH_SYS:-/usr/bin:/bin}" exec sh -c "$*"
