# Test captures

- `cdj3000-loop-handoff.pcap`: 8 s from a club recording of two CDJ-3000s (players 2 and 3),
  both in a loop, with two tempo master handoffs. Only Pro DJ Link packets (UDP 50000-50002) of
  the players; Boothmate's own virtual player is removed, IPs are replaced by 10.0.0.x and MACs
  by 00:00:00:00:00:0n. No track metadata (dbserver) is included. Used by
  `club_capture_keeps_bpm_through_loops_and_handoffs` in `src/cdj/tracker.rs`.
