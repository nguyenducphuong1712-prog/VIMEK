# AI suggestion backends

Suggestions preserve Telex and VNI and operate on the current unspaced chunk. Telex uses 1-5
to pick a displayed candidate; VNI uses F1-F5 so digits still compose tones and marks. Selection
only applies to the exact input displayed. Space types a space, and Esc keeps the typed text. Candidate
requests and feedback run on a worker, with a bounded queue of explicit choices.

Suggestions require Vietnamese mode and the Unicode charset. In VNI, the model reads the
current screen chunk with Vietnamese marks removed (`tie6ng1` displays `tiếng`, model input
`tieng`); digit keys consumed by composition are never sent as text. Literal digits remain.

Release packages (x64) are built with the `native-onnx` feature and the OmniIME models. From
1.2.0 they no longer include the Python server: suggestions run only inside VIMEK, and the
control panel reports missing model or runtime files. A build without that feature (x86) can use
a server only if one already runs on 127.0.0.1. The `native-onnx` feature runs boundary inference, lexicon segmentation, the character tagger's syllable lattice
and the syllable LM directly in Rust through ONNX Runtime. It uses the same full graphs and
ranking defaults as the Python pipeline. Each boundary/tagger input runs at its own length;
padding a batch can change dynamic int8 outputs.

## Local native build

Use the MSVC Rust toolchain and Visual Studio build tools. Extract the official
`Microsoft.ML.OnnxRuntime` NuGet package, including its license and native libraries. The native
feature uses the API declared in `crates/vimek-onnx/Cargo.toml`; the build script validates the
runtime's minimum version. It copies the runtime DLLs and license notices beside VIMEK.

```powershell
./scripts/build-windows.ps1 -Platform x64 -NativeOnnx -OnnxRuntimePackage <extracted-package>
./scripts/prepare-suggest-models.ps1 -Models <extracted suggest-models-4 asset>
./scripts/package-windows.ps1 -Platform x64
```

### Optional Python server (needs the private vi-restore-llm repository)

```powershell
./scripts/build-suggest-server.ps1 -Virestore E:\vi-restore-llm -Models E:\vi-restore-llm\runs -Omni
```

The server build's `-Omni` option uses `ds-boundary-v3`, `ds-tagger-v3-crf` and `ds-syllable-lm-v5`.
`-LmModel` selects another already trained LM explicitly. It does not train or publish models.
Keep the complete `suggest` folder beside the built VIMEK executable, containing:

```text
suggest/models/boundary/  config.json, lexicon.json, boundary.int8.onnx
suggest/models/tagger/    config.json, tagger.int8.onnx
suggest/models/lm/        config.json, syllables.json, lm.int8.onnx
```

`-Weights <dev-result.tuning.json>` copies explicitly fitted ranking weights into the bundle.
An EOS weight stored in that JSON is also used by the Python server; an explicit
`--lm-eos-weight` server argument overrides it. Both `eos_weight` and its alias
`lm_eos_weight` are recognized; `eos_weight` takes precedence when both are present.
The legacy server bundle remains available without `-Omni`. CI builds the x64 package with
`-NativeOnnx` against ONNX Runtime 1.24.4 from NuGet and the `suggest-models-4` release asset
(boundary v3, tagger v3 CRF, syllable LM v5; PolyForm Noncommercial 1.0.0), which
`scripts/prepare-suggest-models.ps1` puts in
`dist/suggest/models`. The server below is not part of release packages; building it needs
access to the private vi-restore-llm repository.

`crates/vimek-onnx/tests/smoke.rs` checks the real models end to end (load, `xinchao` →
`xin chào`, latency) when `VIMEK_MODEL_RUNS` is set and `onnxruntime.dll` is beside the test
executable.

Native initialization occurs on the first suggestion request. Missing or incompatible runtime,
models, unsupported Unicode or inference errors fall back to a local server if one is running;
release packages have none, so suggestions then stop while typing continues. The native
backend supports full LM graphs. The following optional bundle modes select the Python server
automatically, including in a build with `native-onnx` enabled:

- `-Omni -LmCache` additionally copies `<LmModel>/lm.cached.int8.onnx`. Its presence selects
  that graph and enables `--lm-cache`; `-LmCache` without `-Omni` is rejected.
- `-Fuzzy` creates `suggest/models/fuzzy.enabled`, enabling `--fuzzy` recovery.
- A weights file with a nonzero `eos_weight` or `lm_eos_weight` requires the Python backend.

These modes are off by default. Absent or zero EOS fields keep native loading eligible;
invalid EOS values are rejected. Keep the complete bundle when switching modes so its graph
and marker files describe the intended configuration.
The native path remains off after an inference failure until VIMEK restarts.

## Automatic mode

With `ai_auto_level` 1-10 (default 5; 0 keeps the numbered list), no list is shown. When Space
ends an unspaced chunk, the hook waits up to 150 ms for the native backend's answer
(`Backend::last_top`: first candidate, its score margin over the best differently-reading
candidate, whether personal history pins it, and its history bonus). The candidate is applied
when its margin reaches the level's threshold (0.5, 1, 1.5, 2, 3, 4, 5, 6, 7, 8; 3 less when pinned),
it was never taken back (history bonus >= -0.25) and it changes the text. An answer that arrives
after the space is applied if nothing was typed since. Backspace right after an automatic change
types the chunk back as typed, sends a retraction, and leaves that chunk alone on the next Space;
retyping it within the repair window records the person's own text as an override. The local
server reports no scores, so automatic mode needs the native backend.

A chunk of one plain syllable (letters only, at most 7) that automatic mode leaves as typed is
read again with the next chunk: while that one is typed, the worker also asks about both without
the space (`ketnoi`, context before the first) and answers that first. On Space, a two-word answer
replaces both when its margin reaches the level's threshold plus `LOOK_BACK_EXTRA` (1.0);
otherwise the chunk is decided alone. Any key but a letter or Space, a take-back, or an applied
choice ends the look-back. Typed one syllable at a time (2,251 syllables, level 5), right went from
66.5% to 80.9%, wrong from 5.6% to 7.2%, left unaccented from 27.9% to 12.0% (extra 0: 81.5% /
8.0%; extra 2: 78.9% / 6.8%). The native backend runs on one thread.

With `ai_reread_clause` (default on), the hook keeps the chunks of the clause typed since the
last punctuation mark: what is on screen for each and the keys typed. When Space ends a chunk
ending in `. , ; : ! ?`, the clause (at most 16 words, all plain or marked by automatic mode) is
asked about as one chunk, its keys joined, while the mark is typed; a reading with as many words
whose margin reaches the level's threshold plus `REREAD_EXTRA` (1.0) replaces the clause.
Backspace right after types the clause back as it was. A chunk typed with marks, a take-back,
or any key but a letter, digit, Space or the clause mark ends the clause for this. Typed one
syllable at a time (2,251 syllables, level 5, with the one-syllable look-back), right went from
80.7% to 84.6%, wrong from 7.2% to 6.3%. Looking back two or three syllables instead of one
added about one point right and 0.4 wrong.

On 2,402 unspaced chunks of 1-4 words (UD Vietnamese-VTB test sentences, context = the sentence
so far), top-1 was right for 81%. By margin threshold: 0.5 applies 94% of chunks (84% right),
3 applies 75% (93%), 8 applies 46% (99%). Median answer time on 4 CPU threads: 203 ms.

## Local personal history

In the control panel (**Chung > Học thói quen gõ trên máy**, enabled by default when AI suggestions
are active, or via `suggest/models/personalization.enabled`), VIMEK maintains a bounded local
history at `%LOCALAPPDATA%\VIMEK\suggest-history.json`. It combines strong weight updates from
explicit candidate choices (`1-5` / `F1-F5`, decaying skipped top-1 suggestions) with light n-gram
and syllable updates from accented Vietnamese clauses finished during normal typing. Password fields and terminal password prompts (or unverified terminal input) are never sent for
suggestion or learning, and automatic clause learning is disabled across terminal windows as well
as plain ASCII, URL/email/path text and offensive slurs. History decays over time
and is saved atomically.

The native worker owns this file while native inference is active. Before switching to HTTP it
closes the native backend; the server then loads the current file. VIMEK does not send one choice
to both writers. A failed save does not interrupt typing. To disable learning, turn off **Học thói
quen gõ trên máy** in the control panel (and remove `suggest/models/personalization.enabled` if
present, or add `suggest/models/personalization.disabled` when running the standalone Python
server) and restart VIMEK. To reset it, also delete `suggest-history.json` while VIMEK and its
server are stopped. Do not run a second manually configured server writing the same history file.

## Verification scope

The model-free tests cover feedback serialization and safe initialization failures. Optional
tests in `crates/vimek-onnx/tests/pipeline.rs` run against real models and Python-generated
candidate fixtures when `VIMEK_MODEL_RUNS` and `VIMEK_PARITY_FIXTURES` are supplied; otherwise
their model-dependent bodies are skipped. `VIMEK_PYTHON` additionally enables history interchange
checks. The test executable needs the compatible runtime beside it.

These checks establish candidate and history compatibility for the exercised fixtures. They do
not establish quality on a new corpus, latency inside the keyboard hook or caret placement in
Chrome/Office. No desktop automation is needed for the tests.
