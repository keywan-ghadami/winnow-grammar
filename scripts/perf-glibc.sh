# Sourced by compare-perf.sh, profile-cut.sh and profile-stream.sh: fixes
# how glibc's memcpy copies large blocks while callgrind counts.
#
# glibc copies a block of at least its non-temporal threshold with a loop of
# streaming stores, and a smaller one with `rep movsb`. It derives the
# threshold from the cache sizes the processor reports, and under valgrind
# those are valgrind's: the threshold is 1 MiB there, against tens of MiB on
# the machines the parser runs on, where blocks of a MiB are copied with
# `rep movsb`. callgrind counts `rep movsb` once per byte and the loop once
# per instruction, so a read of exactly 1 MiB counted a million instructions
# fewer than a read of a few bytes less. The threshold is fixed here, the same
# on every machine, above the blocks a stream reads, so that both are counted
# as the machines copy them.
export GLIBC_TUNABLES=glibc.cpu.x86_non_temporal_threshold=0x10000000
