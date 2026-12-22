#!/usr/bin/env bash
# Prepares a Boat sandbox machine for this repository.
#
# Fabro runs this file with bash, in the workspace after the checkout, on
# every Boat machine a run starts that has not run this version of it. A
# machine started from a snapshot taken after it ran skips it. Any edit makes
# it run again on the next machine, so every line must be safe to run twice.
#
# It prepares the machine: system packages and toolchains. The project's own
# dependencies are installed by the setup node of each workflow, which also
# runs on Docker and Daytona.
set -euo pipefail

# Run as root through sudo when there is one.
s=$(command -v sudo || true)

# System packages: edit the list to what the project builds with.
packages=(
  build-essential
  pkg-config
  libssl-dev
)
$s apt-get update -qq
$s apt-get install -y -qq "${packages[@]}"

# Toolchains.
<@ bootstrap_toolchains @>

# ACP agent adapters: add the ones the workflows' agents run, one line each.
# They need Node; install it above if the project does not use it.
# npm install -g <adapter>
