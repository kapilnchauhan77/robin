# Voice fixtures

`pauses.json`: 32 sentences said to Robin with a pause inside (`gap_ms`, the quiet between the two pieces). Nothing is
recorded audio: they are the texts the recogniser produces for the two pieces. Two suites read them.

- `engine.rs` (`sentences_cut_by_a_pause_reach_the_task_whole`): every sentence, at its own pause and at 700 and 800 ms,
  reaches the task, the dot or Codex whole, in one piece or joined. The number of sentences that were split is printed.
- `native/macos/Robin/Tests/PauseTests.swift`: with the default setting (700 ms) a pause splits a sentence only when it is
  at least `Ears.quietMs` of the first piece. A piece that ends in a word that needs more (`dangling`) waits 600 ms longer
  and is not split by 700 or 800 ms.

Run: `scripts/test-swift.sh` and `cargo test -p robind --lib engine::tests::sentences_cut_by_a_pause`.

## Instant phrases

No corpus file. The synthetic transcripts for instant commands, links and models by voice are in the tests of `grammar.rs`, `sites.rs`, `route.rs` and `engine.rs`
(`a_whole_phrase_*`, `typed_phrases_*`, `again_and_more_*`, `an_address_is_a_link_*`, `a_whole_phrase_about_the_model_*`). They use the real engine with fake final transcripts, so
time limits (the 15 s of "again", the 10 s of the microphone button), misheard phrases and a final that arrives twice are exact. See `docs/WORDS.md` sections 5 to 8.

Run: `cargo test -p robind --lib engine::tests::a_whole_phrase` (and the other names above).
