# Summary lab

The summary lab is a dev tool. It compares summaries from the summary agent with the summaries of the app's summary pipeline on your own notes. The app does not use it, and it is not in the app build.

## Before you start

- **Your notes leave your computer.** A run sends the transcripts and manual notes of the notes that you choose to the models under test and to the two judge models, through OpenRouter. The lab asks OpenRouter for hosts that do not store request data. Set `zdr` to also ask for zero data retention. A model that has no such host does not run.
- **The run folder holds real note text.** Results go to `.context/summary-lab/` in the current folder. Never commit, upload or share this folder.
- The lab reads your storage folder and never changes it. It works on a copy (the snapshot) in the run folder.

## Keys

| Variable | Use |
|---|---|
| `OPENROUTER_API_KEY` | Every model and both judges, unless the model starts with `litellm:` |
| `LITELLM_BASE_URL`, `LITELLM_API_KEY` | Models that start with `litellm:`, on your LiteLLM server |

The lab reads each value from the environment, else from a `.env` file in the current folder or a folder above it. It never reads the Keychain, and it never writes a key to a run file.

## Commands

Run each command from the repository folder.

```sh
# Which models have a host that runs tool calls and stores no data
cargo run -p summary-lab -- check-hosts --models crates/summary-lab/models/check-hosts.txt

# Call one note tool, as the agent does
cargo run -p summary-lab -- tool list_notes '{"tags": ["Person::Nathan"]}' --root <storage folder>
cargo run -p summary-lab -- tool get_note '{"note_id": "<id>", "transcript": {"from_line": 1, "to_line": 40}}' --root <storage folder>

# Plan a run: prints the notes, the skipped notes and the most model calls
cargo run -p summary-lab -- run --config lab.json --dry-run

# Run, judge and write the report
cargo run -p summary-lab -- run --config lab.json

# Continue a run that stopped: writes only the missing results
cargo run -p summary-lab -- run --config lab.json --resume

# Write the report again from the files, with no network
cargo run -p summary-lab -- report <run name>

# One table from runs with the same notes and models
cargo run -p summary-lab -- compare <run name> <run name>

# Judge runs with the same notes and models in the same requests: the
# reference run's baselines and agent summary k of each run, for each note,
# model and k. The report gives absolute scores, length, error counts and
# the difference to the first run for each note, with a 90% interval.
cargo run -p summary-lab -- versus --name <name> --run <reference run> --run <run>

# Compare the app's pipeline of two runs: baseline k of each run, for each
# note, model and k. Use it for a run whose `pipeline` options are different.
cargo run -p summary-lab -- versus --name <name> --run <reference run> --run <run> --baselines

# Measure how much the scores change from one run of the pipeline to the
# next: baseline k of the first half and of the second half of one run
# with 4 or more baselines.
cargo run -p summary-lab -- versus --name <name> --run <run> --baselines --split
```

## Check a change on development notes

Copy `configs/development.json` to `.context/development.json` in the repository root. In the copy, set `storage` to the absolute path of the storage folder and `notes.ids` to the selected note IDs. Do not commit the copy. The example sends the notes to Haiku through LiteLLM and to both judges through OpenRouter. Check the prices before the run.

```sh
cargo run --release -p summary-lab -- verify --config .context/development.json
```

Select at least two usable notes for the noise estimate. `verify` runs the previous pipeline (separate revision, no cache markers, original prompts and tool limit) and the app defaults four times each per note. It compares the first two previous samples with the last two to measure noise, then compares each new sample with the corresponding previous sample. The check fails if a mean score falls by more than half the width of its 90% noise interval, or if a request fails or a score is missing.

Use `--dry-run` to check the selection without sending requests. Keep the notes unchanged until both runs finish. Use `--resume` after an interruption, or change `name` for a fresh comparison. Keep the reports under `.context/summary-lab/verify-<name>/` private.

## Notes from test audio

The `notes` command makes notes that are not private, so that a lab run does not need the notes of a person:

```bash
cargo run --release -p summary-lab -- notes \
    --audio <file> --audio <file> --storage <folder> --models <folder>
```

- An audio file is an `m4a`, `qta`, `mp3` or `wav` file, as in the app. Convert another file first, for example with `ffmpeg -i <file> <name>.wav`.
- Each audio file goes through the import and the recognition of the app: decode, speaker turns, transcript and verification. The note has no summary. The command sends no request.
- The models folder holds `asr.gguf`, `weights/segmentation.onnx` and `weights/embedding.onnx`. The model catalog (`crates/models`) gives the download address and the checksum of each file. The command uses `parakeet-unified-en-0.6b-q80` as the name of the recognition model; `--model-id` sets another name.
- The title of a note is the file name of its audio file with no extension, as a proposed title. Thus the pipeline also sends the title request for the note, as for a note that the user gave no title. A file whose note is in the storage folder is skipped, so the notes of a storage folder stay the same from one lab run to the next. Delete the storage folder to make the notes again, for example after a change to recognition.
- For each new note, the command prints the audio length, the transcript lines, the speakers and the part of the voiced audio that has transcript text. It prints no transcript text.
- The storage folder must be outside a Git repository. The transcripts of the test audio in `twistymaze/longhand-test-audio` must not go into this repository. The working files are in a folder next to the storage folder, and the command removes it at the end.

`--out <folder>` puts the run folders in another folder than `.context/summary-lab`.

## Configuration

A run reads a JSON file. Only `name`, `storage`, `notes` and `models` are necessary.

```json
{
  "name": "haiku-single-1",
  "storage": "/Users/me/Longhand",
  "notes": {
    "ids": ["<note id>", "<note id>"],
    "list": {"tags": ["Project::Atlas"], "since": "2026-10-01", "limit": 10}
  },
  "models": [
    "anthropic/claude-haiku-5.5",
    {"model": "openai/gpt-oss-20b", "context_tokens": 16000},
    "litellm:halogen-qwen3.8-flash-next"
  ],
  "shape": "single",
  "runs": 3,
  "judges": ["anthropic/claude-opus-5.5", "openai/gpt-6.2-sol"]
}
```

| Field | Meaning | Default |
|---|---|---|
| `name` | The run folder name: letters, digits, `.`, `_` and `-` | |
| `storage` | Your storage folder | |
| `notes.ids` | Note ids to use | |
| `notes.list` | A `list_notes` input. With `ids`, a note must be in both | |
| `models` | Model ids. An object can set `context_tokens`, for example the size that a local Ollama or LM Studio server gives a small model, and `output_tokens`, the most output tokens that the server sends in one reply, when the server enforces less than it reports. `prices` gives the prices in USD for 1,000,000 tokens (`input`, `output`, and optionally `cached_input` and `cache_write`): the lab uses them for the cost of a pipeline step when the server reports no cost in the reply, as with LiteLLM | |
| `shape` | `auto`: `single` when the whole transcript fits in the room for the tool results of one turn, else `readers`, for each note and model. `single`: one agent with the note tools. `readers`: a lead agent also gives line ranges to reader agents, each in a new context, which get the lines and return notes. `steps`: one step for each transcript part, then a merge step. `timeline`: code-driven steps. Agents with no tools write the timeline of each transcript part in order, with the manual notes and the people list of the part before. Then one writer, or a writer for each group of parts and a merge step, writes the summary. The writers can call `get_note` to check a point | `auto` |
| `review` | After the summary, auditors check it against the transcript, part by part, for missed, unsupported, misattributed, out-of-order and noise-as-fact errors. A reviser then gives edits, and the code applies them | false |
| `existing_summary` | Keep each note's summary in the snapshot, so that the agent can read it, as when the app makes a summary again | false |
| `baselines` | Baselines for each note and model. With more than one, the loss uses their mean | 1 |
| `runs` | Agent runs for each note and model. 0 or `shape: "none"` makes only the baselines. Set `judges` to `[]` and judge them with `versus --baselines` or `versus --baselines --split` (`--halves` for short) | 3 |
| `pipeline` | The options of the app's pipeline for the baselines. An option is part of the reuse key of a baseline | the pipeline of the app |
| `strategy` | The reading instructions of the agent | the built-in strategy |
| `history` | `"compact"`: when the context is nearly full, the model writes notes that replace the older messages. `"keep_all"`: a request that does not fit ends the run. `{"trim": n}`: keep only the last n tool results whole | `compact` |
| `prompt` | A summary prompt id | the prompt of each note's type, as in the app |
| `limits` | `model_calls`, `tool_calls` and `malformed_steps` of each agent run. These stop a model that repeats itself; they do not limit cost. `reply_tokens` sets a fixed reply allowance | 100, 200, 3. The reply allowance is the model's output maximum, cut to the room that the request leaves, as in the app |
| `reader_limits` | The same limits for each reader of the `readers` shape | the same defaults |
| `max_chars` | The largest size of one `get_note` result | 25,000 tokens (about the cap of Claude Code's file read tool), at most a quarter of the model's context |
| `token_cap` | The run stops when the agent turns pass this number of tokens | none |
| `zdr` | Ask for hosts with zero data retention | false |
| `judges` | The judge models. `[]` judges nothing | Claude Opus 5.5 and GPT-6.2 Sol |
| `seed` | The seed of the summary order for the judges | chosen and recorded |

The context budget of a model is `context_tokens` when you set it, else the model's input limit in Rig's catalog, else what the model's server reports, else 128,000 tokens.

## What a run does

1. It selects the notes. A note that is busy, has no transcript, has no speech, or cannot be read is skipped. The manifest gives the reason.
2. It copies the selected notes and the `.longhand` settings into the snapshot. It does not copy symlinks or audio.
3. For each note and model, it writes the baseline: the summary from the app's summary pipeline (timeline parts, a writer and an audit), with the same context budget. A later run uses the same baseline again while the note, the model, the budget and the summary prompt do not change. A change to the agent's strategy or shape does not make a new baseline.

### Baselines from before the pipeline

Baselines that the lab wrote before the app used the summary pipeline came from the old method: one summary call, or part summaries and a merge. A new run does not use these baselines again, because their reuse key has no summary method. They stay in `baselines/` and in the older run folders:

- Delete `baselines/` to remove the old files. The next run writes new baselines.
- Do not use `compare` or `versus` to compare an older run with a new run. The two runs have different baselines. Start a new run of the older configuration with a new name.
4. It runs the agent the configured number of times.
5. Each judge gets the transcript, the manual notes and all the summaries of one note and model, with no labels and in an order from the seed. It scores coverage, faithfulness and overall quality from 1 to 10.
6. It writes `report.md` and `report.json`.

## The run folder

```text
.context/summary-lab/
  <name>/manifest.json        configuration, notes, skipped notes, budgets, seed
  <name>/snapshot/            the copy of your notes
  <name>/results/<note>/<model>/baseline.json
  <name>/results/<note>/<model>/agent-1.json    outcome, summary, each turn, tokens, cost, hosts
  <name>/results/<note>/<model>/judge-<judge>.json
  <name>/report.md
  <name>/report.json
  baselines/                  baselines that later runs use again
```

## Reading the report

- **Loss** is the baseline's overall score less the mean overall score of the agent runs, for each judge. A positive loss means the judge gave the agent summaries lower scores than the summary of the app's pipeline from the same model.
- **No summary** is the part of the agent runs that ended with no summary. The outcomes give the reason: `tool_call_limit`, `context_exceeded`, `malformed_calls`, `no_tool_support`, `no_summary`, `cut_off` or `transport`.
- A missing judge result shows as missing. It is never a score of 0.
- **Noise** is half the width of the 90% bootstrap interval over the notes for each judge and score. Check the pair count before using it: four samples give two pairs per note.
- **Findings** counts nonempty lines in auditor replies other than `NONE`, not verified errors. **Applied edits** counts only changes the reviser successfully made. A dash means the run did not record the count.
- **Pipeline steps** gives the usage of each step of the app's pipeline in the baselines: the timeline parts, the group writers, the writer, the auditors, the reviser and the title request. The values are means for one summary. The time of a step is the time in which a request of the step was open, so auditors that run at the same time count once. The app shows the summary before it sends the title request: "Seconds to the summary" has no title time. A baseline from before the lab measured the steps, and a baseline that a run uses again from such a file, counts as not measured.
- The report gives measurements only. It does not say whether a model is good enough.
- The baseline does not have the "Recognition limitation" line that the app adds from recognition data.
