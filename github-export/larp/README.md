# larp GitHub export

Issues, pull requests and comments from `gamingwithhomie/larp`, exported from the GitHub REST API on 2026-12-07.

Each file in `data/` is gzipped JSON Lines: one API object per line, unchanged.

| File | Contents | Items |
|---|---|---|
| `issues_and_prs.jsonl.gz` | every issue and PR (title, body, labels, state, author) | 1,569 |
| `pulls.jsonl.gz` | PR details (head and base branch, merge state) | 1,256 |
| `issue_comments.jsonl.gz` | conversation comments on issues and PRs | 9,441 |
| `review_comments.jsonl.gz` | inline code-review comments | 106 |
| `labels.jsonl.gz` | labels | 45 |

Not included: PR approval reviews and images attached to comments (only their links).

`export.py` made these files (`python -I export.py`, needs the `gh` CLI signed in).
