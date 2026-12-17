#!/usr/bin/env bash
set -euo pipefail

# Drop build-time COPR (and Tailscale) definitions so the runtime image has no third-party repos.
rm -f /etc/yum.repos.d/{lionheartp,washkinazy,mineiro,agaspar,whelanh,scottames}-*.repo /etc/yum.repos.d/tailscale.repo

# --- Task 3: session plumbing
systemctl enable greetd.service
systemctl disable getty@tty1.service
systemctl enable iwd.service
systemctl enable power-profiles-daemon.service
systemctl enable bluetooth.service
systemctl enable tailscaled.service   # `sudo tailscale up` once to log in
# tether (iPhone bridge): the daemon runs per user from login; the class unit sets the
# Bluetooth Class of Device iOS needs before it offers Messages/Contacts permissions
# (bluetoothd resets it on every start; PartOf=bluetooth.service re-runs it).
systemctl --global enable tetherd.service
systemctl enable tether-btclass@hci0.service
# Fedora's grub-boot-success.timer (enabled for every user by base-main) runs grub2-set-bootflag
# 2 min after login, which fails on bootc's read-only /boot ("Read-only file system") and shows
# up as a failed user unit. bootc/ostree don't use GRUB's boot_success flag. Removing the
# /etc symlink here also removes it from existing installs via bootc's /etc 3-way merge;
# user-preset/05-fedora-hypr.preset keeps a later preset run from enabling it again.
systemctl --global disable grub-boot-success.timer
# The iPhone app connects to tetherd's mTLS listener on 5134/tcp (mdns is already open).
firewall-offline-cmd --zone=public --add-service=tether
# Mousehop's DTLS port. Nothing listens until a user enables mousehop.service.
firewall-offline-cmd --zone=public --add-service=mousehop
systemctl enable fprintd.service 2>/dev/null || true   # socket/dbus activated on Fedora; harmless
# base-main enables sshd; a desktop image should not listen by default.
systemctl disable sshd.service

# Fingerprint auth for login/sudo/polkit via PAM (enrol with fh-setup-fingerprint)
authselect enable-feature with-fingerprint
# authselect drops a checksum under /var, which bootc images must not ship (lint
# warning). Removing it is safe: `authselect current/check` still work from
# /etc/authselect, and the next authselect run recreates it.
rm -rf /var/lib/authselect

# --- Task 4: first boot (user creation before greetd; flatpaks once the network is up)
systemctl enable fh-first-boot-user.service
systemctl enable fh-first-boot-flatpaks.service
chmod 0440 /etc/sudoers.d/wheel
chmod 0440 /etc/sudoers.d/zz-fh-update-available

# --- GSettings defaults (system/usr/share/glib-2.0/schemas/*.gschema.override): compile them
# into gschemas.compiled so Nautilus/GTK pick them up without any per-user step.
glib-compile-schemas /usr/share/glib-2.0/schemas
