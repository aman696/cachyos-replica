---
name: build-feature
description: New behaviour, an option, a command or a whole program has to be written.
---
# Build a feature

1. Read the whole description, and the documents it names, to the end. Make a numbered list of every rule in it: names, formats, defaults, order, limits, error messages, exit codes. One line each, in its own words.
2. Look at how the project does a similar thing, and do it the same way: names, errors, tests, style. Use a function that is there already before you write a new one. No new dependency without asking.
3. Find every place that has to know about it: parsing, checking, use, output, help text, docs, tests. Search for the name of a similar feature to find them.
4. Build one thin piece that works from input to output. Run it. Then add the next piece, and run it again. Do not write everything and try it only at the end.
5. Try the edges that fit: nothing, one, many; the limit itself and one beside it; wrong input; spaces, quotes, line breaks and other scripts in text; a missing file; the same thing twice.
6. Go through the list from step 1, one by one. For each rule, run something that shows it. "The tests pass" is not enough: tests often cover only a part of the rules.
7. Do only what was asked. Tell the user about other problems that you saw, and leave them as they are.

In the answer: what it does now, how to use it, and what you ran with what result. Name each rule that you could not check.
