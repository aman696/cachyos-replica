---
name: refactor
description: Code has to be renamed, moved, split or made simpler, and still do the same.
---
# Change code without changing what it does

1. Run the tests first and note the result. If there are none for this part, write a few that hold what it does today, odd cases too.
2. Before a rename or a move, search the whole project for the old name, not only source files: tests, docs, scripts, configuration, templates, messages, file names. Search other forms as well: `old_name`, `oldName`, `OldName`, `old-name`, plural, and parts of strings.
3. Look at each hit before you change it. The same word can mean something else. Names that others rely on (saved files, a public interface, settings of the user) stay, or need an answer from the user.
4. Go in small steps, and run the tests after each one. One kind of change at a time.
5. Keep results, errors, order and side effects. If something looks wrong or useless, find out why it is there before you remove it. A bug that you find is told to the user, not repaired along the way.
6. Simpler means easier to understand, not shorter. Do not add layers for later.
7. At the end search again for the old name in all its forms. Each hit that is left needs a reason. Then run all tests, and start the program once.

In the answer: what changed, what you left on purpose, and the result of the tests before and after.
