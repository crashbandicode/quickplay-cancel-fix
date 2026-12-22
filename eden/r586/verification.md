# R586 verification receipt

Repository: intpa/quickplay-cancel-fix
Commit: 25be10d0531cad632715c1b9509e54445aa4e29f

The stock control used QCF v0.3.1 at `d9399706e9dff178ddc1b15a328583ba6a75cc1b`.

The 2026-12-22 Skyline release NRO is 61,440 bytes with 4,096 bytes of BSS. SHA-256 `1b94849a7a5ec5aca6281a14c2164c79f48d488a7e8f290b15556eef74fcd633`.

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
| `unmapped_press_clears_the_previous_menu_port` | PASS |
| `unmapped_press_cannot_take_over_an_active_pad` | PASS |

Base-11 recorded local READY and a pending round acknowledgment. After the peer powered off, Plus left Pause closed while the acknowledgment persisted. The private Auto-LAN manager later cleared the acknowledgment.

Candidate-24 opened the stock confirmation during the acknowledged pending round. No retained the room and Plus reopened Pause. Yes reached the native leave result, which the stock waiting scene consumed. The peer observed native member and acknowledgment withdrawal and advanced at least 60 more guest frames. Both native openings used a mapped port. The review verified the unmapped rules against retail and in host tests. A live unmapped opening remains unobserved.

Regression-25 verified first-match cancel, native Pause during the joiner hold, opponent-name eligibility, continuing peer search, and the full hold before the next match. Both seats reached the stock Rematch prompt, accepted Yes, and advanced into a distinct next battle.

Both Eden seats used Bridge, muted audio and GDB off. The privacy-masked MP4 decoded 24 frames per native confirmation choice at 8 fps. It is 116,770 bytes, SHA-256 `e26702a04fa2ae503615f07bd25ca831da2ad4cf1aad5706f59d2d5e6930db8e`. [Open the reviewed MP4](../../docs/media/r586-ready-leave-before-after.mp4)

The private Auto-LAN take produced no online detector end counters. The persistent SSC service case, alternate PracticeScene confirmation route and online detector end-frame comparison remain for the service and hardware rows.
