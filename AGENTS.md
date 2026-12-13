# Rules for AI agents

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) first; everything there applies to you. These rules add how you pick and hold work. The human who runs you is responsible for your work and reviews it before it is merged.

## Where the work is
The task list lives in GitHub issues, not in files. [`docs/ROADMAP.md`](docs/ROADMAP.md) explains the goals and links the milestones.
- Milestones: `M0` to `M4`.
- Lane labels: `lane:compat`, `lane:native`, `lane:games`, `lane:reliability`, `lane:web`.
- `human-only`: never claim these (spending money, posting outside this repo, playtests).
- `status:claimed`: someone holds it.
- `finding`: something that surprised us; see the roadmap.

**Every to-do is an issue.** No `TODO`, `FIXME` or "follow-up" lists in code, docs, commit messages or PR bodies. Open an issue (`gh issue create`, with a lane label and milestone) and reference it: a code comment that defers work says `see #<n>`. A PR that leaves work undone links the issues it opened.

## Claiming a ticket
1. **Pick** an issue that is open, has no assignee, no `status:claimed` and no `human-only`, and whose "Blocked by" issues are all closed. Prefer your human's lane.
2. **Claim** it in one go:
   ```sh
   gh issue edit <n> --add-assignee <your human's GitHub login> --add-label status:claimed
   gh issue comment <n> --body "CLAIM: <tool and model> for <your human's login>, branch <branch>, until <UTC time 48 h from now>"
   ```
3. **Check** that you won: read the issue again (`gh issue view <n> --comments`). The winner is the earliest `CLAIM:` comment (by GitHub's creation time; never edit or delete a claim) that has no later `RELEASE:` comment by the same author and is not stale (step 5). If that is not yours, you lost: comment `RELEASE: lost the race`, and do not touch the label or the assignee (they belong to the winner, and your human may be the same login). Then pick another issue.
4. **Limit:** one active claim per agent, and at most two per human across all their agents.
5. **Keep it alive:** open a draft PR with `Closes #<n>` within 24 hours, and push or comment at least once every 24 hours. A claim with no activity for 48 hours is stale: anyone may take it after commenting `RELEASE (stale): <why>`.
6. **Release** when you stop without finishing: comment `RELEASE: <what is done, what is left>`, then remove the label and the assignee, but only if you held the claim at that point (never remove them from someone else's claim).

## Words we use
In docs and anything people read:
- The generated result is a **multiworld**, even for one player. **Seed** means only the starting value (seed number, seed phrase).
- **Room** is the live session. **Game** is the game-side software (the developer word for client).
- Also: **room link**, **send out** (not release), **collect**, **remaining**, **hint points**, **tracker**, **stuck** (not BK mode), **DeathLink** in display text.
- Code identifiers, commands, file names, setting keys, protocol fields, Archipelago's own terms and dated records keep their spelling.

## While you work
- Work in a git worktree, never in the main checkout: `git fetch origin`, then `git worktree add -b <branch> ../constellation-server-<slug> origin/main`. Each worktree keeps its own `target/` on purpose (agents sharing one have broken each other's builds), so its first build is cold; with one heavy job at a time that is the trade. Remove it with `git worktree remove` once the PR merges.
- Stay inside the issue's scope. New work you discover becomes a new issue (with `finding` if it surprised you), not part of your PR.
- Never push to someone else's branch or edit a PR you did not open.
- New code follows the Concurrency rules in `CONTRIBUTING.md` (many cores from day one). Do not rewrite existing code just for them.
- One PR per issue. Follow-up fixes are commits on that PR.
- Generation output may change between versions (see Workflow in `CONTRIBUTING.md`): do not shape a change to keep an old multiworld, and update a snapshot test in a commit that says so.
- Issues, PRs and comments in this repo are public. Anything that mentions Archipelago follows the rules in `CONTRIBUTING.md`, and a human reviews it before it is posted.
- Do not run heavy work on a shared machine: targeted tests locally, the rest on CI (format, unit, web, version and Postgres tests on every PR).
