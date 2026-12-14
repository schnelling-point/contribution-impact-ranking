# Candle backlog snapshot, 2026-11-25

Evidence gathered by hand from
[huggingface/candle](https://github.com/huggingface/candle) with the `gh` CLI
and a local checkout, before the tool existed. Each finding is a test
fixture: the tool has to rediscover it on its own. The items are frozen in
[`tests/fixtures/huggingface-candle.json`](../../tests/fixtures/huggingface-candle.json),
and `tests/candle_fixture.rs` checks the facts below against it.

Many of the pull requests below are the author's own, among them #3458,
#3664 to #3668, #3723 and #4059, and all of the labeled set near the end.

## Backlog size

| | Open |
|---|---|
| Pull requests | 468 |
| Issues | 547 |

```sh
gh pr list -R huggingface/candle --state open --limit 500 --json number | jq length
gh issue list -R huggingface/candle --state open --limit 1000 --json number | jq length
```

## Overlap and duplicate clusters

Found by keyword search (`gh search prs --repo huggingface/candle "<term>"`),
then confirmed by comparing changed files
(`gh api repos/huggingface/candle/pulls/<n>/files`).

### Fused-op backward passes in `candle-nn/src/ops.rs`

Related issue: **#2168**, "No backward pass for `RmsNorm` if tensor is
contiguous" (open).

| PR | Changes | Files |
|---|---|---|
| #3526 | Fix RmsNorm backward (cites #2168) | `ops.rs` +40/-1, `layer_norm.rs` +1/-5 |
| #3613 | Backward for fused layer_norm | `ops.rs` +44/-1, `tests/layer_norm.rs` +61 |
| #3724 | Backward for softmax_last_dim | `ops.rs` +10/-1, `tests/ops.rs` +42/-1 |
| #3823 | Analytic backward for softmax_last_dim and layer_norm | `ops.rs` +74/-2, `tests/fused_grad_tests.rs` +156 |
| #4059 | Backward for rms_norm, layer_norm and softmax_last_dim, plus CUDA | `ops.rs` +266/-6, `layer_norm.rs` +4/-1, `candle-kernels/src/reduce.cu` +102/-50, `tests/ops_bwd.rs` +231 |

Also editing `ops.rs`: #4060 (a gelu_tanh op with forward and backward,
+252/-1 in `ops.rs`). Related by topic, files not checked: #3612 (backward
for fused RoPE kernels).

**What the tool should say:** these pull requests are one cluster, and a
maintainer can choose one of them, or fold the others' tests into it, and
review one pull request instead of five.

Comparing changed items later showed the cluster is five pull requests, not
six. #4060 adds a new op and merges cleanly with each of the five, and
#3526 also merges cleanly with #3724 and #3823, which change other ops.
#4059 is the hub: each of the others adds a `bwd` that it adds too.

### conv_transpose1d backward pass

| PR | Files |
|---|---|
| #4079 | `backprop.rs` +29/-3, `cpu_backend/mod.rs` +3/-2, `tests/conv_tests.rs` +138, `tests/matmul_tests.rs` +28 (also fixes a CPU matmul bug) |
| #4082 | `backprop.rs` +34/-3, `cpu_backend/mod.rs` +2/-2, `tests/conv_tests.rs` +83 |

The same three files and the same feature: a clear duplicate. Both close
#4064. The pair conflicts in `backprop.rs` and `conv_tests.rs`, and sits in
a cluster of six, because #4082's `cpu_backend` change is the same
non-contiguous kernel fix in `conv1d` that #3836 and #4150 make.

### New device backends

| Topic | Issues (thumbs-up) | PRs |
|---|---|---|
| AMD / ROCm | #346 (60) | #3424, #3801 (two competing backends) |
| Vulkan | #1810 (35), #3272, #3985 | #4110 |
| WebGPU / wgpu | #344 (37) | #3379 |
| Intel GPU / SYCL | - | #3974 |

These are the most requested items in the repository, and also the
riskiest. The votes are on the issues, and none of them reach the pull
requests.

### Overlapping quantized kernels

#3723 (packed Q8_0 SDOT) and #3667 (lane=row Q4_K and packed Q6_K) both
edit `candle-core/src/quantized/mod.rs`, `candle-core/src/quantized/neon.rs`
and `candle-core/src/utils.rs`. #3664 also edits `candle-core/src/utils.rs`.
Whichever merges first will force the others to rebase. The tool should
show that they conflict and suggest a merge order, even when one person
wrote them all.

Comparing items showed more: #3723 and #3667 both add `vdot_laneq` and
`par_chunks_mut` and make the same `utils.rs` change, so they are
duplicates as well as overlapping. #3664 changes no item that #3723
changes; sharing a file alone rarely means a conflict.

## Stacked series: f16 KV cache (#3664 to #3668)

#3668 ("wire f16kv changes to Qwen3 ... remove feature toggles for PR
3664-3667") is +2,770/-28 across 18 files. Comparing commit SHAs:

| Base PR | Commits in base | Same SHAs in #3668 |
|---|---|---|
| #3664 parallel f32 elementwise | 4 | 4 |
| #3665 f16 KV cache in CPU flash attention | 2 | 2 |
| #3666 fused neox RoPE | 5 | 4 |
| #3667 lane=row Q4_K and packed Q6_K | 10 | 8 |
| **Total** | | **18 of #3668's 26** |

```sh
gh api "repos/huggingface/candle/pulls/<n>/commits?per_page=100" --jq '.[].sha'
comm -12 <(sort c3668.txt) <(sort c<n>.txt) | wc -l
```

**What the tool should say:** "#3668 is stacked on #3664, #3665, #3666 and
#3667. Review it after them; its own work is 8 commits." Showing reviewers
2,770 lines greatly overstates the review cost.

**Design note:** #3666 and #3667 match only partly. Their branches probably
gained commits after #3668 was cut, so exact SHA matching misses rebased
commits. `git patch-id` values stay the same across rebases, so compare
those too.

## Reach: how many models refer to each shared op

Counted over the 128 entries (files and directories) in
`candle-transformers/src/models`:

| Op or type | Model entries referring to it |
|---|---|
| `softmax_last_dim` | 85 |
| `layer_norm` / `LayerNorm` | 81 |
| `rms_norm` / `RmsNorm` | 58 |
| RoPE (`rotary_emb::rope`, `rope_i`, `rope_thd`) | 43 |
| `QMatMul` / `quantized_nn` | 28 |

```sh
M=candle-transformers/src/models
grep -rlE 'rms_norm|RmsNorm' $M | sed -E "s#$M/([^/.]+).*#\1#" | sort -u | wc -l
```

**Caveats:** this is a text match. It over-counts mentions in comments and
under-counts models that reach an op indirectly, for example through a
shared wrapper module. The code graph (see the [design](../design.md))
replaces it.

The 128 entries come from a local feature branch. Upstream `main`
(e91e4659) has 125. Leaving out `mod.rs` and `with_tracing.rs`, which
aren't models, gives 123 model end points, which is what `check-config`
reports.

**Contrast:** #3666 (fused RoPE, one file, `quantized_qwen3.rs`) reaches one
model. #4059 edits code that 58 or more models refer to.

## Size alone misleads

- **#3741** (a wasm32 and simd128 build fix) is only +38/-76, but it
  touches 15 files across `candle-core`, `candle-transformers`,
  `tensor-tools` and 10 examples. Most of the example edits are mechanical.
- **#3458** (Add Qwen3-Embedding) looks like a self-contained model
  addition, but it also edits five `gemma4/` files (`audio.rs`,
  `config.rs`, `mod.rs`, `text.rs`, `vision.rs`) and
  `examples/gemma4/main.rs`. The tool should flag a model addition that
  edits a different model.

## Votes

Open issues by thumbs-up:

| Issue | Thumbs-up | Opened | Title |
|---|---|---|---|
| #346 | 60 | 2023-08-08 | AMD hardware support for training and Inference |
| #344 | 37 | 2023-08-08 | WebGPU support |
| #1810 | 35 | 2024-03-07 | Vulkan support |
| #1177 | 9 | 2023-10-25 | Model Wishlist |
| #2609 | 8 | 2024-11-11 | Model support: wav2vec2 |

Open pull requests by thumbs-up:

| PR | Thumbs-up | Opened | Title |
|---|---|---|---|
| #2745 | 16 | 2025-01-27 | Implement DeepSeek V3/R1 |
| #2998 | 3 | 2025-06-20 | GLU activation variants |
| #3082 | 3 | 2025-09-10 | 2 ONNX operators and constant mode to Pad |
| #3216 | 3 | 2025-11-27 | Pinned memory |
| #3379 | 2 | 2026-02-19 | Experimental wgpu backend |

**388 of the 468 open pull requests have no reactions at all.**

```sh
gh api -X GET search/issues -f q='repo:huggingface/candle is:issue is:open' \
  -f sort=reactions-+1 -f order=desc --jq '.items[] | [.number, .reactions["+1"], .title]'
gh api -X GET search/issues -f q='repo:huggingface/candle is:pr is:open reactions:0' --jq .total_count
```

## Keyword search doesn't find series

Searching open pull requests for "speculative" returned loosely related
ones (#4113 KV cache truncate, #3768 paged KV cache, #3797 Metal MoE
dispatch, #3236 Qwen2 KV cache management). A speculative-decoding series
has to be found through structure (shared commits, `fixes` links, the same
functions edited, a shared branch prefix) rather than words.

## A labeled set for the type rules

18 open pull requests by the author, whose purpose was known, used to check
the type rules. The guess was written down before the rules existed; the
rules' types are what `analyze` assigns, comparing each pull request with
`main` at `e91e46595c4c`. `tests/candle_types.rs` pins this table.

| PR | Title (short) | Guess | Rules | Why they differ |
|---|---|---|---|---|
| #4137 | Bump minijinja to 3 | infra/deps | infra | |
| #4060 | gelu_tanh op, forward and backward | op + autograd | autograd-training, op-kernel | |
| #4059 | Backward for fused rms_norm, layer_norm, softmax | autograd | autograd-training, op-kernel | It also changes CUDA and CPU kernels |
| #3741 | Fix wasm32+simd128 build | build fix (wasm) | op-kernel | Types are areas, not intents; it gates kernels by target feature |
| #3723 | aarch64 packed Q8_0 SDOT gemm/gemv | cpu-perf (aarch64) | cpu-perf, op-kernel | The architecture is a machine, found from the diff |
| #3722 | Vectorized tanh-GELU for aarch64 | cpu-perf (aarch64) | cpu-perf, op-kernel | The same |
| #3684 | Quantized Qwen3/SmolLM3 resident memory 1.7 to 0.6 GB | model memory | cpu-perf, op-kernel | A memory claim in the title of a kernel change; "memory" isn't a type |
| #3682 | WASM Qwen3-0.6B 3.5x decode | wasm perf | cpu-perf, op-kernel | wasm32 is a CPU target, and a machine |
| #3668 | Wire f16 KV into Qwen3 (series head) | series head | cpu-perf, op-kernel | Series are edges, not types |
| #3667 | lane=row Q4_K and packed Q6_K | cpu-perf (aarch64), series | cpu-perf, op-kernel | The same |
| #3666 | Fused CPU neox RoPE for decode | model perf, series | model-change | It changes one model file, and its title claims no speedup |
| #3665 | f16 KV cache in CPU flash attention | cpu-perf, series | cpu-perf, op-kernel | |
| #3664 | Parallel contiguous f32 elementwise | cpu-perf, series | cpu-perf, op-kernel | |
| #3482 | GradAccumulator for optimizer | training | autograd-training | |
| #3466 | candle-datasets helpers | datasets | datasets | |
| #3458 | Qwen3-Embedding | model-add (it also changes six Gemma 4 files) | model-add, also changes 6 Gemma 4 files | |
| #3450 | Granite Docling and Granite Vision 4 | model-add | model-add, also changes 3 files | It also edits `granitemoehybrid.rs`, `siglip.rs` and `candle-datasets/src/hub.rs` |
| #3325 | TranslateGemma and Gemma module reorg | model-add + refactor | model-add, also changes 4 files | The refactor shows as `gemma.rs`, `gemma2.rs`, `gemma3.rs` and `quantized_gemma3.rs` moved into the new `models/gemma` |

The rules also found that the Vulkan backend (#4110) adds a model,
`quantized_muse_glimmer.rs`, and edits `backprop.rs`. And performance
claims in bodies are too noisy to use: backend pull requests, backward-pass
pull requests and others quote benchmark numbers there. Titles state the
claim when it is the point of the pull request, so `cpu-perf` reads titles
only.

## What recording the fixture found

Every item named above was recorded on 2026-11-26 with

```sh
cargo run -- record-fixtures --target targets/huggingface-candle.toml \
    --out tests/fixtures/huggingface-candle.json
```

which cost 17 of GitHub's 5,000 hourly GraphQL points. All the numbers
above matched, and recording turned up three things that searching by hand
had missed:

- **`ops.rs` is edited by 12 of the recorded pull requests, not 6.** Besides
  the fused-backward cluster, the backend pull requests (#3379 wgpu, #3424
  and #3801 ROCm, #3974 SYCL, #4110 Vulkan) and #3216 (pinned memory) edit
  it too. Clustering by file would merge new backends into the
  fused-backward cluster, so overlaps have to compare functions, not files.
- **#4079 and #4082 both close #4064.** A shared closing reference is
  direct evidence of a duplicate, and cheaper than comparing text. Across
  the whole backlog, 10 issues are each claimed by two or three open pull
  requests, such as #3582 by #3610, #3624 and #3646.
- **GitHub lists at most 250 commits per pull request.** #4110 has 287. The
  fixture keeps the true count, and the local clone provides the full list.

Later additions to the fixture:

- issue #3515 (Candle's vendored flash-attention kernels, 13 months stale)
  and its three fixes: #3520, #3521 and #3576, the last two the same
  kernel update;
- Dependabot's #4036, which bumps minijinja from 2 to 3, as #4137 does
  along with the code changes the new version needs;
- closed issue #3582 and the three open pull requests that still say they
  close it (#3610, #3624 and #3646), closed as completed after all three
  were opened.
