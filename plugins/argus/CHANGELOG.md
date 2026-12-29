# Argus changes

## 0.16.0

- `d` ends a Claude Code session outside herdr from its desk, such as one in a Ghostty tab. It asks first, and the terminal stays open at its shell. Before, you had to go to that terminal. Codex outside herdr you still end there, because its work can go on without its terminal.
- `t` at that question also moves the session's transcript to the Trash, once the session is gone and no other one has it open.

## 0.15.1

- The office closes when its terminal is killed. Before, it went on without one, used a whole processor core, ignored `kill`, and kept its pid file, so the next office would not open.

## 0.15.0

- A floor is a subscription. A session sits on the floor that has the account it is signed in to, whatever folder it is in. Before, the folder decided. The folder still says where a new session starts, and tells floors apart that share an account.
- Claude Code and Codex sessions you start in any terminal have a desk, not only the ones in herdr. A desk outside herdr says which program it is in, such as `in Ghostty`. You can read it here. You answer it, message it and end it in its own terminal.
- When another account is signed in than the building file says, the floor's card, the launcher and `argus building` show both.
- The board room, sounds and the server-room door go by the same floor. At the door the rule of the folder's floor still holds when it is stricter. What a session spent stays on the floor whose account was signed in at the time, from this version on. For older sessions the building file decides.
- Cleaning up old sessions leaves a transcript alone while a session outside herdr is using it.

## 0.14.0

- Start a session in any folder on the disk. In the launcher's Folder field `→` opens the chosen folder and `←` goes up. Before, the list stopped one level under the floor's roots, and anything else needed its exact path.
- A path you type lists the folders it could go on to. A click chooses a folder, and a second click opens it.
- A folder of another floor starts the session on that floor, with that floor's harnesses. Before, a typed path started under the account of the floor you opened the launcher on.
- The Folder field shows more rows in a tall pane.

## 0.13.0

- A card opens over the office when a session needs you. It shows who is asking, what about, and a button for each thing you can do, so you answer with a click from wherever you stand.
- A numbered menu on a session's screen becomes one button per answer. A click presses that number in the session, after argus checks the screen still offers the same answers.
- A session at the server-room door gets `Let in` and `Refuse` with the command it wants to run. A finished turn gets `Reply` with how its last reply ended.
- `Later` puts one thing off, `Next` goes to the next and walks you to its desk, and `Esc` closes the card. A closed card leaves a button that counts what is waiting. `!` opens and closes it.
- `Esc` with the card open closes the card. It takes a second `Esc` to leave the office.

## 0.12.0

- Every saved machine has a level under the server room, whether or not anything runs there. Before, a machine with no sessions had only a cabinet, and nothing you could do with it.
- On a saved machine's level, `Enter` at the lift or `n` from anywhere opens `ssh` to that machine in a new tab. The level has a free desk marked `+ ssh terminal`, and a click on it does the same.
- `Enter` on a remote session's desk opens its terminal in a new tab. Before, it took over the office pane, and getting back took `Ctrl+B` twice and `q`.
- On the Server room screen, a click on a machine in the first line opens a terminal on it.
- A level with nothing running takes only the rows the floors and the board room leave over. In a shorter pane the server room says how many levels are hidden, and one takes the pane when you walk down to it.
- An unreachable machine with no known sessions says `unreachable` on its level.
- Going up from a machine's level with nothing running returns you to the lift you came down in.
- A click where the building was, while only the list is showing, no longer lands on the building.

## 0.11.0

- Each arrow key moves the way it points. `←` and `→` go to the desk on that side, and `→` past a row's last desk is the lift. `↑` and `↓` go to the desk in the row above or below. From the top or bottom row they go to the next floor, where you arrive in the column you left.
- The arrows do the same with the list open beside the building. Before, `←` and `→` changed floor there and `↑` and `↓` followed the list's order. `j` and `k` move through the list.
- `←` at a row's first desk stays there. Before, it went to the end of the row above.
- You walk straight up or down the gap beside a desk to change rows. Before, you went round by the passage at the right wall.
- `←` and `→` walk the server room's aisle.
- `Shift` with the arrows walks freely with the list open too.
- `↑` on the top floor keeps your desk selected. Before, it sent you to the lift.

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
