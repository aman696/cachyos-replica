# /sure: a checked answer

`/sure QUESTION` in the terminal or in `kestrel gui` (menu: Ask for a checked answer) asks for the most reliable answer that this model can give. It takes longer, at most 4 minutes; the time in which kestrel waits for your yes does not count. Esc stops it and keeps the best answer so far.

kestrel picks the method and does the checks that decide. Qwen only does the work in between.

| Your question | What kestrel does |
|---|---|
| Change code, and there are tests | Up to 3 tries, each in its own copy of the project. Your tests decide. The first try that passes is shown as a diff; only with your yes is it written into the project, and `/undo` takes it back |
| Change files, but no tests are known | A normal answer, and it says that nothing was checked |
| Calculations, circuits, units, probability | Computed twice in different ways. kestrel compares the numbers; if they differ, one more round looks only at the difference |
| Documents and the web | Exact quotes first. kestrel looks up each quote in the text that was read and leaves out what is not there. The answer is then made from the remaining quotes only; if that gives something else, Qwen reads the text once more |
| Letters, plans and other texts | A list of what you asked for, a draft, a second reading against the list, and at most one correction. kestrel counts the words itself |
| Everything else | Three independent answers. If they differ, one more round looks at the difference |

## The three lines at the end

kestrel writes them from what really happened, never Qwen:

- **Checked:** what was run, compared or looked up. "nothing" if nothing could be checked.
- **Agreed:** what came out the same.
- For something that does not exist there is no quote. Then "Checked" names what was searched without a hit.
- **Unsure:** what is open. "no check found anything against it" is the best result, and still no proof: tests show only what they test, and the same model can make the same mistake twice.

## Tests

- Name the command if kestrel cannot find it: `/sure fix the parser. tests: python3 -m unittest test_parser.py`. Without that it takes `make test`, `cargo test`, `go test ./...`, `npm test`, pytest or unittest, whatever fits the working folder or its git repository.
- The tests must stay as they are. Qwen cannot change files that belong to them, and kestrel compares them again after each try. Test modules inside of Rust files count, too.
- A copy has all that git does not ignore (and `node_modules`), at most 200 MB and 20,000 files. The home folder is never copied. Copies lie in `~/.cache/kestrel/output/` and are removed at the end, also after Esc.
- One run of the tests may take 120 seconds.
- A copy is no sandbox. The tests run as your user, as they do when you start them.

## Rounds that only answer

For everything but changes, the question is worked on more than once, so nothing may be changed on the way. The tools that write are off, and kestrel refuses commands that clearly change something, such as `rm`, `git commit`, `pip install` or `> file`; only `/tmp` is free. It judges by the text of the command and is no sandbox: a script or `python3 -c` can still write, and only the instruction to Qwen forbids that. So ask for a change as a change (`/sure fix …`), not hidden in a question.

## Where it works

In laptop mode with all tools only. Not in the VM modes, not with `--tools web`, `readonly` or `none`, not in plain mode and not in scheduled tasks. Qwen cannot start it. All other questions of kestrel stay, and `/sure` answers none of them. After a download in the chat it also asks before it runs the tests.

## Is it worth it?

Measured on 2026-12-25 with the normal model, one run for each task, answers judged by a script: 20 calculations, 6 questions about documents, 6 small code repairs, 8 short questions and 1 letter.

| | Plain question | `/sure` |
|---|---|---|
| Right | 38 of 41 | 40 of 41, after faults that the same tasks had shown were corrected; 36 of 41 before |
| Middle time | 6 s | 20 s (calculations 29 s, longest 179 s) |

So this is no proof that it is right more often: the tasks were mostly too easy for that, and those that failed at first were asked again. What it did show:

- Two calculations found real mistakes, such as a wrong resistance that the plain question answered with confidence. They cannot find a question that is read wrongly both times; that happened once in an early version, and it said that no check found anything.
- For documents, the quotes alone sometimes gave a wrong answer, because one quote was missing. Reading once more put that right.
- For code, each repair passed at the first try, with and without `/sure`. The gain is that the project stays untouched until the tests pass and you say yes. Tests show only what they test: further tests that only the script knew failed for 2 plain repairs and for 1 of `/sure`.
- For short questions that need no program, three answers cost time and rarely change anything.
