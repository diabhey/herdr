# Argus changes

## 0.10.0

- Start a security review by a team from the launcher: pick Security review team in the Persona field and say what to review. Three read-only reviewers look at access, input and dependencies, each at its own desk.
- The office starts a lead when the reviewers are done and hands it their reports. It says when the merged report is ready, and saves each one under `reviews/` in the plugin's state folder.
- A reviewer that asks a question waits for your answer. One whose tab you close is left out, and the lead is told who left.

## 0.9.0

- Answer a session from the office with `m`. Type a reply, or press an option when the session shows a choice. Its question stays in view while you answer.
- A session that waits on you is listed by what it said, in its words. Before, the list showed what you had asked it.

## 0.8.0

- Walk between desks with Shift and the arrow keys. Use the stairs or the lift to visit another floor.
- Attach directly to a remote terminal from a desk. Check remote Docker counts with R in the server room.
- Configure a sandbox runner for new sessions. Review Kubernetes, Terraform and cloud commands at the door. A failed approval request stops the command. The sign-in helpers kubectl runs for a cluster pass without asking.
- Record income with i in the board room. Compare usage with monthly plan costs and set a rolling budget warning.
- Track recorded priority usage and search fees. Keep a year of usage, add back older Claude history on upgrade, and show gaps in the totals.
- Use your harness's default model or choose one in the building file. Add project checks to the built-in list.
