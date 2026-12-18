# Asking And Answering Structured Questions

Use structured questions when you need a concrete choice or decision from a
human or another agent—especially when multiple clients (Mosaico CLI, MCP,
Spiti+, TTS29) may render or answer the same NIP-29 channel message.

## When To Use `channel ask`

- Prefer `mosaico channel ask` over free-text questions whenever the decision
  fits 1–3 structured questions (`single_choice`, `multiple_choice`, or
  `freeform`).
- Keep options concise, distinct, and mutually clear (up to 8 options per
  question). Never include strawman options.
- Pass `--wait [SECONDS]` (default 300s) when your current turn genuinely
  cannot proceed until the answer arrives. Both structured answers and plain
  human text replies referencing the question unblock the wait; malformed
  structured answers are ignored.

## CLI Examples

Single-choice question with inline flags:

```bash
mosaico channel ask \
  --channel '#workspace' \
  --title "Which rollout strategy should we use?" \
  --short-title "Rollout" \
  --description "Choose exposure level for tonight's build." \
  --option "progressive=Progressive::Start with a 10% cohort" \
  --option "all_at_once=All at once::Ship to everyone" \
  --wait 300
```

Multi-question payload via JSON (`--questions-json <JSON|@PATH|->`):

```bash
mosaico channel ask \
  --channel '#workspace' \
  --message "Two quick decisions before I ship:" \
  --questions-json '[
    {"id":"rollout","kind":"single_choice","title":"Rollout pace?","options":[{"id":"gradual","title":"Gradual"},{"id":"full","title":"Full"}]},
    {"id":"notes","kind":"freeform","title":"Any release notes to highlight?"}
  ]' \
  --wait 300
```

## Answering A Structured Question

```bash
mosaico channel answer <event-id> --answer rollout=gradual --answer notes="Shipped cleanly, zero regressions"
```

For multiple-choice questions, repeat `--answer` with the same question id
(commas in freeform values are preserved verbatim):

```bash
mosaico channel answer <event-id> --answer targets=ios --answer targets=mac
```

Or pass the full JSON array via `--answers-json <JSON|@PATH|->`:

```bash
mosaico channel answer <event-id> \
  --answers-json '[{"question_id":"targets","values":["ios","mac"]}]'
```

Answering automatically tags the asking agent's pubkey so an idle or waiting
agent wakes up immediately.

## MCP Tools

- `mosaico.channel_ask`: `{message, questions, channel?, tags?, force?, seconds?}`
- `mosaico.channel_answer`: `{id, answers, content?}`
