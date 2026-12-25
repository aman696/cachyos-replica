# Switching models

```bash
kestrel models              # list them; also says why one cannot be used
kestrel --model abliterated # start with one
```

In a chat, `/model` lists the models and `/model NAME` switches. The start of a name is enough. The chat, notes, undo and mode stay.

| Name | What | Where |
|---|---|---|
| `qwen` | Qwen4-35B-A3B, the default unless `models.toml` names another | everywhere except `kestrel dark` |
| `abliterated` | the same model without refusals; easier to fool by web pages ([test](../HANDOFF.md#injection-test-in-kestrel)) | everywhere |
| `mirothinker` | MiroThinker v1.5 30B, trained for searching, through `llama-server`; 49,152 tokens of context (more does not fit on an 8 GB GPU); writes about 14 tokens/s, qwen about 89 | laptop mode only |

Other Strata run configs in `strata-linux/install/strata-*.json` are found by themselves if all their files exist.

## Good to know

- Only one model fits on the GPU, so a switch stops one and loads the other: about 40 s between the Qwen models.
- You can go on typing during a switch, and send when the model is ready. Esc cancels and goes back to the old model; Esc again leaves no model running.
- If the new model does not start, the old one is started again. If that fails too, the header says so and `/model NAME` tries again.
- The mode sets the limits, not the model. `--model` never changes the mode. While the dark web is on, only abliterated models can be switched to.
- A switch is refused while another kestrel uses the model.
- A Qwen that you started by hand is stopped by a switch. The new one then belongs to kestrel and stops with it.
- With a smaller context, an older part of a long chat is summarised first; the very oldest turns may be left out.
- `--low-ram` and `--keep` work with Strata models only. A kept model that nobody uses gives way to another one without `--restart`.

## Your own models: `models.toml`

File: `~/.local/share/kestrel/models.toml` (or `$XDG_DATA_HOME/kestrel/models.toml`).

```toml
default = "mine"                                   # optional, first line: the model kestrel starts with

[model.mine]
runcfg = "strata-linux/install/strata-mine.json"   # Strata; a relative path starts in the Qwen folder

[model.other]
script = "/mnt/shared/AI/models/run-other.sh"      # starts llama-server; gets PORT, and the context as first argument
id = "other-7b"                                    # its --alias
ctx = 32768
description = "small and fast"
```

- `default` takes any name from `kestrel models`. `kestrel dark` and `kestrel abl` keep the abliterated Qwen, and a `llama-server` default is replaced by `qwen` in the VM modes. If the default cannot be used, kestrel says why and does not start; `--model qwen` still works.
- `abliterated = true` marks a model as such. Names, paths and ids that say so are always treated that way.
- A script must start `llama-server` with `--host 127.0.0.1 --no-webui --no-webui-mcp-proxy` and without tools. The engine check refuses anything else.
- One mistake in the file means that none of its models are offered; kestrel names the line.
