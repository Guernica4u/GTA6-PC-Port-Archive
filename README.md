# ReVIctory GitHub export

Issues, pull requests and comments from `ReTerryDavis/ReVIctory`, exported from the GitHub REST API on 2026-12-07.

Each file in `data/` is gzipped JSON Lines: one API object per line, unchanged.

| File | Contents | Items |
|---|---|---|
| `issues_and_prs.jsonl.gz` | every issue and PR (title, body, labels, state, author) | 19 |
| `pulls.jsonl.gz` | PR details (head and base branch, merge state) | 247 |
| `issue_comments.jsonl.gz` | conversation comments on issues and PRs | 442 |
| `review_comments.jsonl.gz` | inline code-review comments | 0 |
| `labels.jsonl.gz` | labels | 10 |

Not included: PR approval reviews and images attached to comments (only their links).

`export.py` made these files (`python -I export.py`, needs the `gh` CLI signed in).
