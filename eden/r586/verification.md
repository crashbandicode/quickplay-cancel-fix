# R586 verification receipt

Repository: intpa/quickplay-cancel-fix
Commit: 96a77fc1e1027cc9d0144bcb6b8decde6df91d86

The 2026-12-22 release candidate NRO was 57,344 bytes with 4,096 bytes of BSS. SHA256 5bf178b8e17464eaebfb547a68b49276a0157c3dcd6d435e4418de8ec04de855.
The stock control ran QCF v0.3.1 from d9399706e9dff178ddc1b15a328583ba6a75cc1b.

| Test | Result |
| --- | --- |
| `verify_baseline_peer_stopped_pending` | PASS |
| `verify_candidate_native_choices` | PASS |
| `verify_first_match_regressions` | PASS |
| `verify_native_rematch_regression` | PASS |
| `the_character_select_lobby_matches_the_rematch_lobby` | PASS |
| `a_rematch_lobby_is_left_alone` | PASS |
| `every_joined_quickplay_match_is_held_and_hosts_are_not` | PASS |
| `acknowledgement_keeps_pause_available_until_round_completion` | PASS |

The Base-11 stock control recorded local READY and a pending round acknowledgment. After the peer guest powered off, Plus left Pause closed while the acknowledgment persisted. The private Auto-LAN round manager later cleared the acknowledgment.

Candidate-20 opened the stock Leave Battle confirmation in the same pending-round window. No retained the room. Yes reached and consumed the native leave result. The peer observed ordinary native withdrawal and advanced at least 60 more guest frames.

Regression-22 verified first-match cancel, opponent-name eligibility and the native joiner hold. The private Auto-LAN detector classified the played sessions as playback. Regression-23 qualified both stock Rematch prompts and Yes inputs, then verified a distinct next battle and advancing frames on both seats.

The masking and decode review verified both recorded native choices. The masked before-and-after MP4 is 114,892 bytes, SHA256 c67ae3f1d748d9b6e4d3894223bc7111a2778ad6ef46b1b434d61f564487b079. [Open the reviewed MP4](../../docs/media/r586-ready-leave-before-after.mp4)

The persistent SSC service case and physical checkout require their own run receipts.
