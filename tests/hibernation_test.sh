#!/usr/bin/env bash
# Runs inside the built image, as root. fh-setup-hibernation against stub disk/systemd tools, and the shipped config.
set -uo pipefail
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

t=$(mktemp -d); bin=$t/bin; mkdir -p "$bin"
export STUB_LOG=$t/log FH_SWAP_DIR=$t/var/swap FH_LOCKDOWN=$t/lockdown PATH=$bin:$PATH
mkdir -p "$t/var"; echo '[none] integrity confidentiality' >"$t/lockdown"
stub() { printf '#!/bin/bash\necho "%s $*" >>"$STUB_LOG"\n%s\n' "$1" "$2" >"$bin/$1"; chmod +x "$bin/$1"; }
stub btrfs 'case "$1 $2" in "subvolume create") mkdir "$3" ;; "filesystem mkswapfile") [[ ${STUB_MKSWAP:-ok} == ok ]] && : >"${@: -1}" ;; esac'
stub mkswap ': >"$2"'
stub findmnt 'case $* in *FSTYPE*) echo "${STUB_FS:-btrfs}" ;; *) echo /dev/mapper/luks-x ;; esac'
stub lsblk 'echo "${STUB_LSBLK:-crypt}"'
stub df 'printf "Avail\n  %s\n" "${STUB_AVAIL:-9999}"'
stub selinuxenabled 'exit 0'
stub chcon 'exit ${STUB_CHCON:-0}'
stub systemctl 'exit ${STUB_SYSTEMCTL:-0}'
stub busctl 'echo "s \"${STUB_CAN:-yes}\""'
stub gum 'exit 1'
swap=$FH_SWAP_DIR/swapfile
run() { : >"$STUB_LOG"; out=$(fh-setup-hibernation "$@" 2>&1); rc=$?; }
ram=$(awk '/^MemTotal:/ { print int(($2 + 1048575) / 1048576) }' /proc/meminfo)

# declined, locked down, no room, failed creation: an error and no swap file
run; check test "$rc" -ne 0; check test ! -e "$swap"
echo 'none [integrity] confidentiality' >"$t/lockdown"
run --yes; check test "$rc" -ne 0; check grep -q 'Secure Boot' <<<"$out"; check test ! -e "$swap"
echo '[none] integrity confidentiality' >"$t/lockdown"
STUB_AVAIL=$((ram + 9)) run --yes; check test "$rc" -ne 0; check grep -q 'Not enough disk space' <<<"$out"; check test ! -e "$swap"
STUB_MKSWAP=fail run --yes; check test "$rc" -ne 0; check test ! -e "$swap"; check test ! -e "$swap.new"

# any later failure takes the new swap file away again, or the unit would turn it on at the next boot
STUB_CHCON=1 run --yes; check test "$rc" -ne 0; check test ! -e "$FH_SWAP_DIR"
STUB_SYSTEMCTL=1 run --yes; check test "$rc" -ne 0; check test ! -e "$FH_SWAP_DIR"
STUB_CAN=na run --yes; check test "$rc" -ne 0; check test ! -e "$FH_SWAP_DIR"
# an ordinary directory in the way is refused untouched, an empty one replaced by a subvolume
mkdir "$FH_SWAP_DIR"; touch "$FH_SWAP_DIR/keep"
run --yes; check test "$rc" -ne 0; check test -e "$FH_SWAP_DIR/keep"; check test ! -e "$swap"
rm "$FH_SWAP_DIR/keep"

# created at RAM size, private, labelled, turned on
run --yes; check test "$rc" = 0
check test "$(stat -c %a "$swap")" = 600
check grep -q "^btrfs filesystem mkswapfile --size ${ram}g " "$STUB_LOG"
check grep -qx "chcon -t swapfile_t $FH_SWAP_DIR $swap.new" "$STUB_LOG"
check grep -q '^btrfs subvolume create' "$STUB_LOG"
check grep -qx 'systemctl start var-swap-swapfile.swap' "$STUB_LOG"
check bash -c '! grep -q "not encrypted" <<<"$1"' _ "$out"
# again: keeps the file, repairs the label
run; check test "$rc" = 0; check bash -c '! grep -q mkswapfile "$STUB_LOG"'; check grep -q '^chcon' "$STUB_LOG"
# logind's "no" is reported as a failure, but a swap file from an earlier run is kept
STUB_CAN=na run --yes; check test "$rc" -ne 0; check test -e "$swap"
# removal: kept when it cannot be turned off, gone otherwise, and fine when there is none
STUB_SYSTEMCTL=1 run --remove --yes; check test "$rc" -ne 0; check test -e "$swap"
STUB_CAN=na run --remove --yes; check test "$rc" = 0; check test ! -e "$FH_SWAP_DIR"; check grep -q 'only suspends' <<<"$out"
run --yes; run --remove --yes; check grep -q 'other swap on disk' <<<"$out"
run --remove; check test "$rc" = 0
# another filesystem, unencrypted
STUB_FS=xfs STUB_LSBLK=part run --yes; check test "$rc" = 0
check grep -q '^mkswap ' "$STUB_LOG"; check grep -q 'not encrypted' <<<"$out"
run --bogus; check test "$rc" = 2

# the last value in the merged config wins, so no later drop-in may override ours
conf() { systemd-analyze cat-config "$1" | grep -E "^$2=" | tail -1; }
check test "$(conf systemd/logind.conf HandleLidSwitch)" = HandleLidSwitch=sleep
check test -z "$(conf systemd/logind.conf SleepOperation)"   # its default falls back to suspend
check test "$(conf systemd/sleep.conf HibernateDelaySec)" = HibernateDelaySec=2h
check test "$(conf systemd/sleep.conf HibernateOnACPower)" = HibernateOnACPower=no
unit=/usr/lib/systemd/system/var-swap-swapfile.swap
check systemd-analyze verify "$unit"
check grep -qx 'ConditionPathExists=/var/swap/swapfile' "$unit"
check test "$(readlink -f /usr/lib/systemd/system/swap.target.wants/var-swap-swapfile.swap)" = "$unit"
check bash -c 'l=$(lsinitrd /usr/lib/modules/*/initramfs.img) && grep -q systemd-hibernate-resume-generator <<<"$l"'
check grep -q 'present_terminal fh-setup-hibernation' /usr/bin/fh-menu
check grep -q 'systemctl sleep' /usr/bin/fh-menu

rm -rf "$t"
exit $fail
