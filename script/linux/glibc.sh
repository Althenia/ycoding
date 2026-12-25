#!/bin/sh
set -eu

folder=$1
floor=$2
for program in ycoding-native ycoding-runtime ycoding-chrome-host; do
  symbols=$(x86_64-linux-gnu-objdump -T "$folder/$program")
  needed=$(printf '%s\n' "$symbols" | sed -n 's/.*GLIBC_\([0-9][0-9.]*\).*/\1/p' | sort -Vu | tail -n 1)
  case $needed in
    [0-9]*.[0-9]*) ;;
    *) echo "$program: no glibc version was read" >&2; exit 1 ;;
  esac
  echo "$program needs glibc $needed"
  [ "$(printf '%s\n%s\n' "$needed" "$floor" | sort -V | tail -n 1)" = "$floor" ] || { echo "$program needs a newer glibc than $floor" >&2; exit 1; }
done
