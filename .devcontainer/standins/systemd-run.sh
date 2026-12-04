#!/bin/sh
# devcontainer stand-in: a container has no user systemd session.
#
# build.sh (and run.sh, on the host) put their work under
# `systemd-run --user --scope -q --collect -p MemoryMax=... -- <command>`: the
# scope's only job is to cap the memory the build may use. Here it drops the
# scope's options and runs the command itself. The build is the same work in the
# same order; it just is not capped.
while [ $# -gt 0 ]; do
    case "$1" in
        --) shift; break ;;
        -p|--property|--unit|-u)
            [ $# -ge 2 ] || { echo "systemd-run stand-in: $1 requires an argument" >&2; exit 2; }
            shift 2
            ;;
        --user|--scope|--collect|-q|--quiet|--pty|-t) shift ;;
        -*) shift ;;
        *) break ;;
    esac
done
[ $# -gt 0 ] || { echo "systemd-run stand-in: nothing to run" >&2; exit 2; }
exec "$@"
