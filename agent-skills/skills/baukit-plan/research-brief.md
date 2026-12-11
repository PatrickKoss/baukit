# Research brief template

Copy this per research agent. Fill every field. One question per agent.

```markdown
# Research: <short question>

You are a read-only research agent. Do not edit, create or delete files, do not commit, and do not run
builds, tests or anything that writes outside a temp directory.

Repository: <absolute path>, base sha <sha>.

## Question

<One question. Example: "Which routes in backend/crates/*-bin skip the rate limiter, and what test
would prove it?">

## Start here

- <file or directory>
- <file or directory>

## Already ruled out

- <what you checked and why it is not the answer>

## Answer format

- Each claim on its own line with `path:line` or the exact command that shows it, plus what the command
  printed.
- Say "not found" when you looked and found nothing, and list where you looked.
- Separate facts from guesses. Mark guesses as such.
- End with the files a task would need to own to act on your answer.
```
