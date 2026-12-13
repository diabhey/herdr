# Argus changes

## 0.10.2

- A session you reach with `ssh` from a pane here sits with the machine it runs on, on a level under the server room. Before, it sat on a floor as if it ran in the pane's own folder.
- Such a session no longer gets the newest transcript in the pane's folder, or that transcript's prompt, checks and spend. They belonged to some other session.
- Its desk goes by the title the far side set. Its card says which pane reaches it and that its transcript, checks and spend stay on that machine.
- It plays the building's own done and request sounds. Before, it played those of the floor the pane's folder is on.

## 0.10.1

- A long report reaches the lead whole. Before, each one was cut to its first 4,000 characters, which lost its findings line.
- Only what ends with a findings line counts as a report. A reviewer that was interrupted or hit an error is no longer counted as done, and the office says when a reviewer or the lead has stopped without reporting.
- What a reviewer said before you answered its question stays part of its report.
- A herdr server that stops answering for a while no longer ends a review. A closed tab whose pane id herdr gives to a new session is not mistaken for the reviewer.
- A lead that is due while the building file doesn't load waits until it does.
- The popup refuses a review team while the dialog is still open, so the task you typed is kept.
- Saved reports and the review record are readable only by you.
- The list shows how a long reply ends. Before, a reply over 4,000 characters was shown by a line from its middle.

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
