#!/usr/bin/env bash
# make-pulse.sh DIR HZ: a PulseAudio of the tests' own (socket DIR/pulse)
# whose microphone, tone.monitor, hears HZ all the time: QEMU's wav files
# only record. Runs until it is stopped.
mkdir -p "$1"
HOME=$1 XDG_RUNTIME_DIR=$1 PULSE_RUNTIME_PATH=$1 exec pulseaudio -n --daemonize=no --exit-idle-time=-1 --use-pid-file=no \
  --disable-shm=yes --log-level=error -L "module-native-protocol-unix auth-anonymous=1 socket=$1/pulse" \
  -L "module-null-sink sink_name=tone rate=48000 channels=2" -L "module-sine sink=tone frequency=$2" \
  -L "module-null-sink sink_name=out rate=48000"
