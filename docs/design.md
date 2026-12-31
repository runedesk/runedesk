# How RuneDesk behaves, and why

The decisions behind the app: what it does in the cases that are not obvious, and the reason. Paths are relative to [`desktop/`](../desktop). RuneDesk 0.1 is the version from before, which was made with Electron and shares no code with this one.

## Sessions, terminal and settings

- The list has the order that people give it, by dragging or with Alt and the arrow keys. **Recently used** in the filters sorts by last use instead. Filters do not show how many sessions they would find.
- **Folders take the place of the groups.** Each group of an old profile becomes a folder with the same sessions in it. There is one level of them. They come first in the list, and the sessions without a folder come below.
- A session gets into a folder by dragging it there, with **Move to folder** in its menu, or in its form. A folder is made with the arrow beside **New session**, with the right button on the list, from the search, or by entering a new name in the form of a session.
- Dropping a session on a folder puts it at the end. Dropping it between two sessions puts it there, also in another folder. A closed folder stays closed. While someone drags a session out of a folder, a place to drop it appears for sessions without one.
- **Folders have the order that people give them**, by dragging or with Alt and the arrow keys. A folder and what is in it move together. They start sorted by name, and a new one comes last.
- **The button with the folder shows all sessions without folders**, as one list. RuneDesk remembers that. Each session names its folder there, and dragging changes the order but no folder. A new folder brings the folders back.
- Right and Left open and close a folder, and Left on a session goes to its folder. With Alt and the arrow keys a session stays inside its folder. E renames a folder. RuneDesk remembers which folders are open.
- Deleting a folder keeps its sessions. They stay in the list without a folder. RuneDesk asks first, except for an empty one.
- A search, a filter or **Recently used** shows one list of sessions without folders, and then nothing can be dragged.
- **The + behind the last tab** opens the same search as Ctrl+K from any screen. A terminal on this computer is its first line, so + and Enter open one.
- **Start in folder** is for SSH and Local sessions. It has nothing to do with the folder in the list. Leave it empty to start as usual. Changing the protocol clears it, because a path on this computer means something else on a server.
- For SSH, use a path on the server, such as `/srv/app`, `~` or `~/my work`. RuneDesk types `cd` and Enter into each new shell, also in a copy of a tab and after a reconnect. It quotes the name as it does for **Follow the terminal**. The files follow the shell as usual.
- **Command to run after connecting** comes next. If the folder is missing, the shell says so and the command still runs where the shell is.
- An SFTP session has no shell, so it has no such field. **Start in folder** does not work on a Windows server whose shell is `cmd`. Use **Command to run after connecting** there.
- **The right mouse button on a tab** offers Rename, Duplicate, Detach and Close. A phone has no Detach. A double click renames too. The name is of that one tab, is not saved, and goes when the tab closes. A copy opens right behind its tab, with a connection of its own and a number in its name. The search has Duplicate too.
- **Split** opens a search for a session to put after this pane. Enter opens the same session again. Below it are a local terminal and the saved sessions. A tab has room for up to 16 panes, in any mix of SSH, SFTP, remote desktops and local terminals.
- A session alone in a tab of the main window moves with its connection if it still leads to the same place, including the jump hosts. A failed or ended one tries again. A connection in another grid or window stays there. It does not hide a tab that is free to move. A session already in this grid always gets another connection here.
- **Open in a grid** on a folder with 2 to 16 sessions opens them in their order. Each time makes a new tab named after the folder. A session that cannot connect says why in its own pane. The first pane gets the keyboard.
- The grid takes as many columns as the smallest square that would hold all the panes. It uses as few rows as it needs and shares the panes evenly between them. Fuller rows come first. Seven gives three, two and two. Each row fills the width. A window taller than it is wide swaps rows and columns. Opening the drawer never turns the grid.
- Each pane has its own title, with a number for another connection to the same session. A tab shows the first title and the number of panes. Rename names the whole grid. The last pane keeps that name. A tab that joins another keeps its own name above its session. When two grids join, the first pane of the incoming grid carries its name unless it already has one of its own.
- The line above the session shows which pane has the keyboard. Ctrl+Tab and Ctrl+Shift+Tab go through the panes in order on the way to the next tab. A click goes to the pane it brings forward. The wheel scrolls the terminal under the pointer without moving the keyboard. All visible panes keep drawing. The dot for new output and the state that most needs attention are for the whole tab.
- **Move to its own tab** puts a pane right behind the grid. **Add to the tab in front** puts another tab at the end of the grid. Both keep the connections. **Close**, the cross and the middle button close the last pane used. The one in front before it takes the keyboard. **Close all** closes each pane. The last one closes the tab.
- **Show your sessions in a sidebar**, under Appearance in the settings, puts them on the left of an open session, as in RuneDesk 0.1. It is off to begin with, also after an import, because the tabs and Ctrl+K lead to every session without taking any room.
- One click in the sidebar goes to a session or opens it. If the session has failed or ended, it connects again, as from the list. If it has several tabs that are equally alive, the one in front stays there. The folders are those of the list, so one that is closed here is closed there too. The dot shows the state of an open session.
- The search in the sidebar finds sessions and no commands. Enter opens the one that stands out and brings the whole list back. Escape empties the search and then returns the keyboard to the session. Until then the session hears of no key, and a question from its server does not take the keyboard away.
- The sidebar is only in the main window. It gives way in full screen, and in a window that is less than 800 points wide: a terminal with its files open would be too small there. For the same reason, neither the sidebar nor the drawer can get so wide that nothing is left between them.
- Messages wait while a menu is open, because they would cover it.
- Only a connection that opened counts as used. A failed one does not move anything.
- Deleting a session leaves its open tab alone. The question before it says so.
- Not there any more: Duplicate for a saved session, opening the last tabs at launch, and the Live strip. The first two did nothing in RuneDesk 0.1, and the tabs do the job of the third.
- Closing the main window ends every session. RuneDesk asks first about open texts with changes that can still be saved. A restart for an update also asks about the sessions.
- **The terminal can have any installed font whose letters all have one width.** The list holds what is on this computer. Geist Mono comes with RuneDesk and is the default. The rest of the window always uses Geist.
- A font from an old profile stays the choice even if it is not on this computer. The settings then say that Geist Mono takes its place. `monospace` was the default in RuneDesk 0.1 and becomes Geist Mono.
- The symbols that prompts use come from `Symbols Nerd Font`, if that is installed. RuneDesk brings none.
- A font that is installed while RuneDesk runs shows up after a restart.
- **Each usual way to copy and paste works in the terminal:** Ctrl+C with a selection, Ctrl+V, both with Shift, Ctrl+Insert, Shift+Insert, the right button, and on Linux the middle button. All of them ask before they paste several lines.
- **The right button copies the selection and clears it.** Without a selection it pastes. This works even in programs that use the mouse, such as Claude Code. Hold Ctrl to give such a program a plain right click, for instance to open its menu. Shift keeps the click here. A program that got the press gets the release only if it still asks for the mouse. Otherwise the release does nothing, because the shell would take it for typed text.
- **A click opens a link**, as in RuneDesk 0.1, also in programs that use the mouse, such as tmux. Such a program does not hear of that click, because on a server it has no browser to open the link in. It does hear of a drag that starts on a link. If the text does not say where the link leads, a label does.
- An address that fills a line to its end goes on in the next one. Programs that draw the whole window break long addresses themselves. So a line that ends exactly at the edge with an address takes the first word of the next line along.
- Two quick changes to the settings or to a star are both kept. Each one says only what it changes.
- About says in which folder RuneDesk keeps everything.
- Screen readers hear the small explanations under a switch too.

## Pictures in the terminal

- **A click on the path of a picture opens it**, in a terminal on this computer and in an SSH session. It works like a click on a link, also in programs that use the mouse. A double click selects the word there, as anywhere in a terminal. It needs nothing from the program or the server, except SFTP in an SSH session.
- RuneDesk shows PNG, JPEG, GIF, WebP and BMP files of up to 32 MiB. An animation stands still. The same pictures open from the files, too.
- A path can be a whole one, start with `~`, or start in the folder of the program that has the keyboard. Where a Linux server does not tell that folder, the one that the shell reports counts, and then the home folder. On this computer it is the first folder that has the file: the one that the shell reports or that the usual prompt of PowerShell shows, and then those that the programs in the terminal are in. PowerShell with a prompt of its own has to report its folder with OSC 7, because the system does not know it.
- A path with spaces has to be in quotes, unless it starts with the letter of a drive. Where it is not clear if the words in front belong to a path, as in `C:\out as plot.png`, the longer one counts if it is there. A path that a program breaks into several lines only works if each line is full.
- On Windows a path to another computer does not open, such as `\\server\share\a.png`. Windows would sign in there with the account of whoever clicked, and any output can contain such a path.
- **Programs can draw pictures into the terminal**, with the graphics protocol of Kitty. They scroll with the text. RuneDesk only takes pictures that are in the output itself. A program cannot name a file to show, because on a server that would be a file of another computer. Animations, and pictures placed relative to others, are not there.
- One terminal keeps up to 64 MiB of pictures. The oldest go first. If a pane gets too narrow for a picture, the rest of it is back once there is room again. One that starts beyond the new edge is gone.
- **Claude Code** asks the terminal for its name and only draws in those that it knows. So RuneDesk answers that question with `ghostty (RuneDesk …)`. Ghostty is a terminal with the same protocol. This works over SSH without any setup.
- **Codex** looks at the variable `KITTY_WINDOW_ID`. RuneDesk sets it in a terminal on this computer. Most servers do not accept variables from outside. For Codex on a server, put `export KITTY_WINDOW_ID=1` into **Command to run after connecting**, or into the startup file of the shell there.
- **On Windows, a terminal on this computer needs a newer console** than the one in the system, which takes pictures out. The installer and the portable archive bring one from Microsoft, `conpty.dll` and `OpenConsole.exe`. A portable copy that updates itself only replaces its program, so one from before these files needs a new download. Without them, everything but drawn pictures works.
- tmux and screen hold drawn pictures back. A click on a path works there too, but only a whole path or one from the home folder is sure to be found.

## Sessions in their own windows

- **Drag a tab outside the window and let go**, choose **Detach** in its menu, or search for **Detach this tab** with Ctrl+K. This works on Windows, Linux and macOS. Several windows can stay open, also while the main one is minimized.
- While you drag, the name follows the pointer. Over a pane in another tab it shows where all the panes will go, before or after that one. The last pane used in the tab being dragged gets the keyboard. If the panes do not fit, nothing moves. Escape cancels the drag.
- Elsewhere outside the strip, letting go opens a window. That includes the sidebar, the drawer, the statistics of a tab with one pane, Sessions, Settings and the tab being dragged itself.
- The new window opens where you let go, even on another screen. On Wayland the system chooses the place. It also chooses when you use the menu or the search.
- The whole tab moves, with all its panes, files and connections. It leaves the strip. The next tab comes forward, or the previous one if there is no next one. Moving a tab that was in the background leaves the one in front alone.
- **Back to main window** puts it back in its old place and brings it forward. Closing its window does the same. To end the session, choose **Close** in the session menu. Closing a pane leaves the others there.
- There is no strip in a separate window. Ctrl+Tab goes around its panes. **Split** opens its search in that window. **Move to its own tab** brings that pane to the main window and brings the window forward. Ctrl+K and **Edit session** lead to the main window. A remote desktop that has the keyboard still gets its keys.
- Opening a session that already has its own window brings that window forward. On Wayland the system may only mark it.
- Questions about a session stay with it. Even when the main window closes, a question about an open text appears where that text is.
- RuneDesk remembers no grids or windows the next time it starts.

## Files

- An SSH pane opens the files only when someone asks for them, on the connection it already has. If the server refuses them, the terminal goes on.
- An SFTP pane asks only for files. It opens no shell and runs no startup command.
- A session with SFTP turned off has no Files button.
- Folders come first, then names without regard to case.
- Names do not have to be UTF-8. Whatever cannot be shown, or would hide something, is spelled out, such as `\xe9` or `\u{202e}`. Everything works on the real bytes.
- A list stops after 100,000 entries and says so. An open text stops after 256 KiB or 10,000 lines.
- A typed path can start with `~`, and is otherwise relative to the folder on the screen.
- A new name cannot contain a slash, so renaming never moves a file.
- Double-click and Enter open a folder or the text of a file. A link does what its target does. Deleting a link removes the link.
- The text of a file can be changed and saved, with the button or with Ctrl+S. RuneDesk writes into the file itself, so it keeps its owner, permissions and links. Line ends and a byte order mark stay the way they were.
- A Markdown file opens as a preview. Two buttons or Ctrl+E lead to its text and back, and the preview shows changes that are not saved yet. An empty file opens as text.
- A link to a heading of the same file goes there. The names are those that GitHub uses. Otherwise the preview only opens web addresses, like a terminal, and says where another link leads. Pictures are links, so nothing is fetched. HTML and links with a reference show as text.
- A Markdown file only opens as text if drawing it could take the whole stack or all memory and end RuneDesk, or keep it busy for long. That is so with very many lists, quotes or marks inside each other, with a huge table or paragraph, and with more than 10,000 lines. What is in code counts too, so that nothing can hide there.
- A text that is longer than RuneDesk shows, or that is not in UTF-8, can only be read. Saving it would lose something.
- RuneDesk only saves if the file still has in it what it had when it was opened. Otherwise it asks. Something else can still write to the file in the moment between that look and the saving, because SFTP cannot lock files.
- Closing a text with changes asks first. Closing the window of RuneDesk does too, and so does a restart for a new version. If the connection is lost, the text waits until the session is connected again. If the session leads to another server by then, saving asks first. The text goes along when its pane moves. Closing a pane discards its unsaved changes. **Close all** does the same for every pane.
- Deleting removes a file or an empty folder, never the content of a folder.
- A download goes into a temporary file next to the chosen one and takes its place when it is complete. If it replaces a file, only those who could use that file can use the new one. An upload of a new file works the same way, under a name that ends in `.part`.
- An upload never replaces a file unasked. The question waits in the row of that upload and never takes the keyboard, because the server decides when it comes.
- An upload over an existing file writes into that file. It keeps its owner, permissions and links that way. If the upload stops halfway, RuneDesk says that the file is incomplete.
- Closing a tab stops its transfers and gives the server three seconds to remove what is unfinished. If the connection is lost or the server is slower than that, a `.part` file can stay behind there.
- After a reconnect the files are where they were. If the session has another host, port, user or credential by then, they start again in the first folder.
- **Follow the terminal** is on in every new tab. Where nobody can tell which folder the shell is in, the switch turns itself off without a word. Someone who turns it on there reads why it does not work.
- It works with any shell on a Linux server. RuneDesk asks `/proc` which folder the shell is in, on a channel of its own and at most twice a second. It only does so after the shell has printed something, and while somebody sees the files. Nothing is typed into the shell to find out. The switch is right above the files.
- It works both ways. When someone goes to another folder in the files, RuneDesk types ` cd '…'` and Enter into the shell. Many shells keep a command out of their history if it starts with a space.
- Before that, RuneDesk asks the server whether the shell waits for a command: a shell without a script has to have the keyboard, and it has to read single keys, as shells do while someone edits a line. So nothing gets into an editor, another program or a script that asks for something. The files then go alone, and say why.
- It also leaves a command alone that is not finished, because the folder would become a part of it. That is so if something was typed since the last Enter or Ctrl+C, also while another program still ran, if a backslash comes before Enter, or if the shell shows that it wants more: with `>`, with `quote>` and the like in zsh, or with nothing at all in fish. What a program such as `less` got does not count if the shell shows the same prompt after it as before it.
- Some cases remain. A function of the shell itself that waits for a single key looks like a prompt. If someone changed what their shell shows when it wants more, only the backslash tells. A prompt that is nothing but `>` counts as such a question once someone has typed. A shell that leaves its terminal alone at the prompt, such as `dash` or `tcsh`, never comes along. Those that do are bash, zsh, fish and the `ash` of BusyBox. A folder with a backslash or a control character in its name is not typed.
- A shell that runs inside the shell counts. While another program runs, the files stay where they are. That includes tmux, screen, `ssh` to another computer, and a shell of another user, such as `sudo -i`.
- Where a server does not tell, for example because it is not Linux, the folder comes from what the shell reports with OSC 7. If it reports nothing either, RuneDesk offers a line for `~/.bashrc` to copy. The next point is only about such servers.
- A report that comes before anything is typed tells RuneDesk what the server calls itself. If the first one comes later, the shell could be on any computer by then, so RuneDesk does not follow it. Someone who turns the switch on there sees the name in the report, and can say that it is the right one. Reports with another name are ignored. The shell does not come along there, because such reports do not say whether it waits for a command.
- Not there yet: selecting several files, and copying whole folders.

## Forwarding and statistics

- The files and the forwards share one drawer beside the terminal. It shows one of them at a time. In a grid it names the pane in front. The drawer stays open at the same width as long as any pane offers that tool. If the session in front has no such tool, the drawer says so and leaves the keyboard alone. Its button and key still close it.
- A forward is saved with its session and does nothing until someone starts it. It runs on that one connection. The same session in another pane knows nothing of it.
- Imported forwards are kept, and do not start either. RuneDesk 0.1 stored them but never read them.
- After a reconnect nothing starts by itself, because a forward opens a port. RuneDesk says how many stopped.
- When the shell ends, the connection ends, and its forwards and statistics with it. So exiting the shell also closes the forwards. RuneDesk does not wait for them.
- A forward listens on `127.0.0.1` unless someone enters another IP address. Anything else is refused, also in an imported forward, because a server may take `*` or a name for all of its addresses. An address that other computers can reach gets a warning, in the form and in the list.
- A local forward does not start on a port that another program has at `0.0.0.0` or `::`. Windows would allow it and send the connections of that program to the forward.
- A local forward leads to what the server can reach, and the server looks up the name. A remote forward leads to what this computer can reach.
- Stopping a forward closes the connections that go through it. One that is still starting can be stopped too. If the server refuses to stop listening, RuneDesk says so.
- When one side of a connection through a forward is gone, the other side is closed as well.
- Programs that send a lot through a forward wait for the line to the server, so keys typed in the terminal do not have to.
- A forward that runs cannot be changed or deleted there. If that happens in another tab, the running one goes on as it was started. The list says so if it was changed. A deleted one stays in the list until it stops.
- Agent forwarding and X11 forwarding are not there. RuneDesk refuses every channel that a server opens without being asked. The old switches are kept in the library and do nothing.
- Statistics are in a bar below the terminal, as in RuneDesk 0.1: rings for CPU, memory and disk, then the network, the uptime and the system. In a grid each terminal has a bar of its own at the bottom of its pane, with its own Claude and Codex limits. Remote desktops and files have none and keep the room. A narrow pane leaves out the network, then puts the names above the numbers, then leaves out shares before limits. A pane that is too low has no bar, and nobody asks its server. The charts need more height than the bar, and enough width for their numbers. In a narrow pane, each number is below its name and leaves out the amounts. All of this depends on the size of the pane and never on which one is in front, because moving the keyboard must never resize a terminal or a desktop. A click on a bar shows charts above it, in every pane and tab with room for them. Nothing opens because the pointer passes by, because that changes the size of the terminal.
- RuneDesk takes a sample once a second while the terminal is on the screen. On a server the samples have a channel of their own. On this computer they run apart from the thread that serves the shell. Pauses are gaps in the charts. The last 300 samples are kept until the connection ends.
- **Show how busy a server is**, in the settings of the terminal, turns off the bar for both kinds of terminal. Then RuneDesk takes no samples and opens no other channel by itself. That helps with devices that allow only one.
- They need Linux on the server, with `sh` and `/proc`. The disk also needs `df`. What is missing is a dash. If nothing comes, the bar says why and offers another try. In a narrow pane the reason takes the place of the shares. A server that sends more than one answer to a question has to wait with the rest.
- On this computer RuneDesk asks Windows directly. On Linux and macOS it uses `sysinfo`. Only the drive with Windows or the file system at `/` counts. Asking about other drives can wake them or hang on a missing network drive.
- Windows can count the same bytes on Ethernet, a Hyper-V adapter and several filters. Only hardware interfaces that are not filters count. On a Mac the adapters start with `en`. On Linux only `lo` is left out.
- The first sample has no CPU load and no network rate, because both compare two samples.

### Claude Code and Codex

- **Show Claude and Codex usage** is off to begin with, also in an older library. It needs **Show how busy a server is**. With either switch off there is no check and no channel for it.
- Usage belongs to an account and changes slowly. An SSH terminal asks when it comes into view and every five minutes while it stays there. Each check has a channel of its own and at most 15 seconds. Neither the shell nor the other statistics wait for it.
- All local terminals share one reading, even in separate windows. RuneDesk starts a check every five minutes while at least one is in sight. If everyone changes tabs during a check, it finishes and keeps the answer. Coming back shows the reading with its original age. Closing RuneDesk stops Codex at once. Setup and removal apply to all local terminals.
- The rings show the share used of five hours and a week. A narrow bar shows the fuller limit of each tool. Point at a gauge, click it or tap it to see both limits, the reset times on this computer and the age of the reading. A limit disappears when it resets, even in the open window.
- The first line says which account the tool uses, when RuneDesk can tell. The same email can belong to several workspaces, so the name of a shared workspace follows it. This works even on **Set up Claude**. An account alone adds no gauge.
- A Codex reading says **old** after ten minutes. That gives one missed check time to catch up. Claude Code reports after an answer, so a short break can leave a good reading unchanged. It says **old** after half an hour.
- There is nothing extra where neither tool is installed. RuneDesk never asks for the tools' logins or reads their login files. It makes no requests to their sites. For SSH the check filters the answers on the server. Only the numbers, whether the tools are available, the email and the workspace name come back. RuneDesk never saves or logs the account.
- The check runs without an interactive shell. It misses a login, `CLAUDE_CONFIG_DIR` or `CODEX_HOME` set only in someone's shell. A missing account says nothing about whether someone is signed in.
- Codex answers through `codex app-server`, with its own login. RuneDesk looks in the usual places for npm, nvm and Bun. After initialization it asks for the limits and `account/read` together. It never asks to renew the login. Either answer can come first. Once the limits arrive, RuneDesk waits at most two more seconds for the account. The length of the window says which limit it is. Sometimes the first is the week.
- A missing command, an older version or no login leaves no Codex gauge. RuneDesk starts it only if `~/.codex` exists, or on this computer the folder named by `CODEX_HOME`. On a server the command needs `timeout -k` so even a stuck one ends on the server. macOS and old versions of BusyBox do not have that, so Codex is left out there.
- Here RuneDesk looks in its own `PATH` first, then the usual folders, including Homebrew on a Mac. On Windows it takes an `.exe` or `.cmd` and opens no console. Codex has eight seconds. Closing its input usually ends it. A Windows job or a separate process group on Unix lets RuneDesk stop the launcher and its children together.
- For Claude Code, the check looks for `oauthAccount` in `~/.claude.json`, in the layout Claude writes. It takes the email and, only for a team or enterprise, the organization name. The rest of the file can hold prompts and secrets. On a server it stays there. Here RuneDesk skips the other fields and leaves out the account if the file exceeds 4 MiB. The profile can be a link to a regular file. RuneDesk refuses a link to `.credentials.json` or `auth.json` on this computer.
- RuneDesk never starts `claude`. Even `claude auth status` can renew a login. Cutting it short can sign someone out. Before 2.1.40 Claude could take the words for a question to the model.
- The account is the one in the settings now. The Claude numbers are from its last answer. Just after a change of account they can still belong to the one before.
- Claude Code reports limits only on paid plans such as Pro and Max, and only after its first answer. **Set up Claude** asks before changing anything. **Don't ask again for this session** hides the offer for that saved session. **Don't ask again on this computer** covers all local terminals, including saved ones. Turn **Show Claude and Codex usage** off and on again to bring the offer back for all sessions.
- After setup, RuneDesk looks for the first Claude reading once a minute while the terminal is in sight, for at most an hour. These extra checks do not ask Codex.
- With permission, RuneDesk writes `~/.claude/runedesk-usage.sh` and sets `statusLine` in `~/.claude/settings.json` to run it. This happens directly here and over SFTP on a server. It creates the folder and file if needed. It changes only the command of an existing status line. The old command gets the same input and keeps its output. The script remembers the old entry for undo.
- On Windows the status line needs Git Bash. RuneDesk checks `CLAUDE_CODE_GIT_BASH_PATH`, then Git on the path and in the usual program folders. The Bash in System32 runs WSL. Without Git Bash nothing changes. Removal works without Git.
- The script uses `sh` and `awk`. It saves only the percentages, the reset times and the time it saw them in `~/.claude/runedesk-usage`. A private temporary file takes its place in one step. An answer without limits leaves the last reading alone.
- Open **Claude** in the bar and choose **Remove setup…** to restore the old status line and remove both RuneDesk files. Turning off checks leaves the setup in place. If someone replaced the status line, removal leaves the settings alone. If a changed status line still runs the script, RuneDesk leaves both alone and says why.
- A last answer can leave a file of numbers behind. Setup accepts it if it is a regular file. It can replace an unused script only if the whole file matches a script RuneDesk would write. Neither file may be a link.
- The settings must be a plain JSON object of at most 256 KiB. As for saving a text, RuneDesk checks again for changes before writing, follows a link and keeps the permissions. Here it writes a private file beside the target first and replaces the target in one step. The time limit for checking ends before the first change. Once writing begins, only the individual SFTP requests have a time limit.

## Jump hosts

- **A session can connect through another saved SSH session**, its jump host. That works for terminals, files and remote desktops. A jump host can have one of its own, so a chain can have any length.
- RuneDesk signs in at the jump host first. Then it asks it for a connection to the next server and signs in there, through that connection. So a jump host sees no password and no text of what is behind it. It is the same as `ssh -J`, and the jump host has to allow TCP forwarding.
- The jump host looks up the name of the server and connects to it. So the address in a session is the one that the jump host knows it by.
- Each server on the way has its own fingerprint, its own login and its own saved password, as in a session of its own. A question says which server it is about. Each of them also has the whole time to answer.
- RuneDesk never connects around a jump host. If it is gone, is no SSH session or misses something, the session says so and does not connect. The form offers no jump host that would lead back to the same session. There is one gap, for a desktop that sends people on to another computer. It is described with the remote desktops below.
- A session that others connect through cannot be deleted. RuneDesk names the others.
- Trusted fingerprints belong to an address, as in OpenSSH. Two servers behind different jump hosts can have the same private address. Then the second one looks like a server whose key has changed. A name of its own for each of them helps.
- When a jump host is gone, everything behind it ends too, and the reason names the jump host. If a line just goes silent, RuneDesk cannot always tell which of the servers stopped answering, and may name the last one. A tab that closes says goodbye to the last server first.
- A tab belongs to the way it took. If the jump host of a session leads somewhere else after an edit, the session opens in a new tab, and an old tab that connects again starts with fresh files.
- Each tab has a connection to the jump host of its own.
- The client for remote desktops can only connect to an address. So while such a session is open, RuneDesk listens on a random port of `127.0.0.1` that leads to the desktop behind the jump host, as `ssh -L` does. Other programs on this computer could connect to that port too, and would have to sign in at the desktop. The certificate still has to be the one for the real address.
- **Test** in the form and **Open in** another program are not there for such a session, because both would connect directly.
- `ProxyJump` in an SSH config comes along with an import, if it names one server. Several of them in one line, and `ProxyCommand`, are listed as not imported. As in OpenSSH, the first of these lines counts, also if RuneDesk cannot use it.
- A host in an SSH config is one that is saved already only if its jump hosts are the same too.

## Remote desktop

- RuneDesk speaks the protocol itself, with IronRDP and on both systems. No password is ever an argument for another program.
- The connection is always encrypted with TLS. Network level authentication is used wherever the server offers it. A server that only knows the old encryption of RDP itself is refused.
- A certificate that this computer does not trust by itself needs a person, who compares its SHA-256 fingerprint. The answer counts once or from now on, for that address. The password is only sent after that. Another certificate than the trusted one is a warning.
- Farms and connection brokers send people on to another computer. RuneDesk does not follow, because nobody has said that they trust that computer. The session ends with its name, so that it can get a session of its own. IronRDP starts to connect there by itself and has no setting against that. RuneDesk only hears of it then and stops it at once. So the other computer can see that somebody here tried to connect, and that attempt does not go through a jump host.
- **Ignore certificate warnings** from RuneDesk 0.1 is kept in the library and does nothing.
- A password is asked for before the connection starts, and again if the server refuses it. A new one is saved only after the server has let someone in with it. It is not saved when someone had to type on the desktop before that, because the password may have been wrong.
- `CORP\ana` is the account `ana` of `CORP`, unless the session has a domain of its own.
- The server has 25 seconds to show something. Time that people take to answer does not count. The desktop appears with its first picture, not before.
- A desktop fills its pane in real pixels and follows it a quarter of a second after the last change. Widths are even, and sides stay between 200 and 8192 pixels. A session can have a fixed size instead, which is made smaller to fit and never larger.
- Some servers cannot change the size of a desktop. The first change then connects again, which takes about ten seconds. After that, RuneDesk stops asking such a server, draws the desktop smaller if necessary and turns off the buttons that make everything larger.
- Everything on the desktop is as large as in the window of RuneDesk: 150% there is 150% here. RuneDesk 0.1 guessed that from the height of the pane. The buttons in the toolbar go from 100% to 500% and count until the tab closes.
- While a desktop has the keyboard, it gets every key, also Ctrl+W, Ctrl+K, Ctrl+Tab and F11. These stay here: Ctrl+Alt+Home goes to the buttons above the desktop, Ctrl+Alt+Enter switches full screen, and Ctrl+Alt+End sends Ctrl+Alt+Del.
- In full screen the tabs and the toolbar stay visible, so there is always a button to leave it.
- Only the desktop in front gets keys, mouse events and what is copied here. Dragging a tab over it sends nothing. When the keyboard goes to a menu, another pane or another window, RuneDesk releases every key and mouse button over there. The session goes on.
- Keys are sent as places on the keyboard, and the server is told which layout is in use here. On Linux RuneDesk cannot tell, and the server uses its own.
- On Windows, a desktop with the keyboard also gets the keys on which Windows acts itself: the Windows key, Ctrl+Esc, Ctrl+Shift+Esc, Alt+F4 and Alt+Space. In full screen it gets Alt+Tab and Alt+Esc too. In a window, those two lead to another window here. RuneDesk 0.1 took the Windows key even while something else had the keyboard.
- That needs a hook, for which every key on this computer waits. It is only there while a desktop has the keyboard, and it has a thread of its own, so a busy window never holds up a key. Windows keeps Ctrl+Alt+Del and Windows+L for itself in any case.
- While the hook is there, all keys for the desktop come from it, not only the ones above. The window would deliver the others later, so F4 could overtake its Alt. It also passes on the Ctrl that Windows makes up for AltGr, which would turn letters into shortcuts over there. If Windows takes the hook away, the window helps out until there is a new one.
- RuneDesk does not listen to keyboards and mice as devices, which winit would do by itself. It is known to keep Windows from calling a hook for keys to our own window.
- A shortcut that another program has reserved for itself works here and is sent as well, because Windows does not say that it is reserved.
- Someone who holds Alt since before the desktop had the keyboard is still busy here, so Alt+Tab leads on to the next window.
- On Linux, the system here keeps all of these keys. The Windows key is never sent from the keyboard there, because it would open a menu on both sides.
- The button with the keyboard sends Ctrl+Alt+Del, the Windows key, Alt+Tab and Alt+F4 on both systems.
- When someone leaves a desktop with Alt or the Windows key down, as with Alt+Tab, RuneDesk presses Ctrl over there before it lets go. Otherwise a menu would open there each time.
- A Ctrl, Alt or Shift that was already down when the desktop got the keyboard does not count over there.
- Caps Lock and Num Lock are brought in line whenever a desktop gets the keyboard. On Linux this does not happen.
- Text and pictures that are copied on one side can be pasted on the other, unless the session says otherwise. The server hears of what is copied here when its desktop gets the keyboard, and only then. That includes a password that somebody copied from the vault. If the clipboard here is empty by then, or holds something else, the server hears that too and nobody can paste the old thing any more. What is copied over there can take a moment to arrive. For two seconds after somebody leaves a desktop, its window still accepts a copy. That gives them time to move to the terminal beside it or to another tab and paste there. A later copy stays over there.
- What is both text and a picture, such as cells of a table, goes across as text. Transparent parts of a picture become white over there.
- Formatted text arrives without its formatting. Files do not go across. For those there is the shared folder.
- A text or a picture of more than 128 MB ends the session. A few bytes that claim to be a larger picture are ignored. The session also ends with a message of more than 16 MB about sound or 512 MB about the shared folder, so that a server cannot fill the memory. The second one is that large because Windows sends whatever a program saves with one call as one message. One way is still open: IronRDP has no limit for the channel that changes the size of the desktop. A server that somebody trusts could make RuneDesk keep up to 4 GB there.
- **Windows Server 2025 sometimes mixes up the order of two messages while a session starts**, about one time in a hundred. The encryption notices that and refuses the rest. RuneDesk silently tries once more then.
- The sound of a desktop comes out here if the session says so. Otherwise the desktop is silent.
- A session can share one folder with the server, as `\\tsclient\Shared`. The server can read, change and delete everything in it, and the folder itself. It cannot get out of it, not through links either. The folder has to be on a disk of this computer, and may itself be behind a link. If it is gone, the session does not open and says so.
- RuneDesk 0.1 shared every drive together with the clipboard, or the home folder on Linux. An imported session shares no folder, and the clipboard option has nothing to do with folders any more.
- The name that the server gets for this computer is always `RuneDesk`.
- When a session ends, its last picture goes away and the reason that the server gave is shown. Nothing connects again by itself, although RuneDesk 0.1 had an option for that, which did nothing.
- If RuneDesk cannot show a desktop, someone can open it in another program, from the menu of the session or after an attempt that failed. That is Remote Desktop Connection on Windows and the SDL client of FreeRDP on Linux, because `xfreerdp` asks for the password in a terminal. The program gets the address and nothing else. It asks for the account and the password itself, and it has its own trusted certificates. RuneDesk writes no `.rdp` file, but that program may remember the address. On Windows, RuneDesk only starts the one in the folder of Windows itself.
- If the variable `SSLKEYLOGFILE` is set, the TLS library writes the keys of a connection to that file, as browsers do.

What works, and how that is known. The test server is the one from the IronRDP project, on loopback. The real Windows is Windows Server 2025 in a disposable virtual machine. `tests/real_windows.rs` connects to it from Windows 11 and from Ubuntu 22.04, and the window has run on it, with a remote desktop to that same machine. Both only run by hand, because CI has no such machine.

| Capability | State | Windows | Linux |
| --- | --- | --- | --- |
| First picture, updates, reasons for the end | works, also with a real Windows | `tests/rdp_lifecycle.rs`, `tests/real_windows.rs` | the same tests, those without a real Windows in CI |
| Trust, sign-in, wrong password | works, also with a real Windows | `tests/rdp_lifecycle.rs`, `tests/real_windows.rs` | the same tests, those without a real Windows in CI |
| Size and scale | works, also with a real Windows. It draws everything larger at 150%, without connecting again | `tests/rdp_lifecycle.rs`, `tests/ui_desktop.rs`, `tests/real_windows.rs` | the same tests, those without a real Windows in CI |
| Keys and mouse | works, also with a real Windows | `tests/ui_desktop.rs`, `tests/real_windows.rs`. By hand in the window: typing, dragging a window | the same tests, those without a real Windows in CI |
| Windows key, Alt+Tab, Alt+F4 from the keyboard | works, also with a real Windows. In tests that press real keys, eight of eight runs passed there. By hand, Alt+F4 closed the program over there and not RuneDesk | `tests/real_keyboard.rs`, `src/platform/keyboard.rs`, `src/platform/keyboard/hook.rs`, `tests/ui_desktop.rs` | **missing**: the system here takes them |
| Ctrl+Alt+Del, Windows key, Alt+Tab, Alt+F4 from a menu | works, also with a real Windows, except that nobody has tried Alt+F4 from the menu there | `tests/ui_desktop.rs`, by hand in the window | the same tests in CI |
| Through a jump host | works, also with a real Windows behind its own OpenSSH server | `tests/jump_hosts.rs`, `tests/real_windows.rs` | `tests/jump_hosts.rs` in CI |
| Farms and connection brokers | **missing**. The session ends with the name of the other computer | `tests/rdp_lifecycle.rs` | the same tests in CI |
| 16 bits per pixel | works with the test server. Kept from old sessions, not offered in the editor | `tests/rdp_lifecycle.rs` | the same tests in CI |
| Text on the clipboard | works, also with a real Windows and the real clipboard here. Up to 0.2.1, the window never passed on what was copied here. Up to 0.2.3, it could get lost right after somebody had copied something over there | `tests/rdp_lifecycle.rs`, `tests/ui_desktop.rs`, `tests/real_windows.rs`, by hand in the window | the same tests, those without a real Windows in CI |
| Pictures on the clipboard | works, also with a real Windows, into Paint and back. On Wayland it depends on the desktop there whether RuneDesk may see pictures | `src/rdp/picture.rs`, `tests/rdp_lifecycle.rs`, `tests/ui_desktop.rs`, `tests/real_windows.rs`, by hand in the window | the same tests, those without a real Windows in CI |
| Formatted text and files on the clipboard | **missing**. Text arrives without its formatting. Files need the shared folder | - | - |
| Sound | the test server hears that its sound was played. The tests play silence, so nobody has listened yet | `tests/rdp_lifecycle.rs` | the same tests in CI |
| Microphone | **missing**, as in RuneDesk 0.1 | - | - |
| One shared folder | works, also with a real Windows, with files of 20 MB in one piece | `tests/rdp_lifecycle.rs`, `tests/real_windows.rs` | the same tests, those without a real Windows in CI |
| Printers, smart cards, USB | **missing**, as in RuneDesk 0.1 | - | - |
| Several monitors, full screen from the start | **missing**. The options did nothing in RuneDesk 0.1. They are kept in the library | - | - |
| Opening the desktop in another program | works on a real Windows, where Remote Desktop Connection asks for the account itself. Nobody has started FreeRDP with it yet | `tests/ui_desktop.rs`, `src/platform/viewer.rs` | the same tests in CI |

## Packages

- The app is called **RuneDesk**, and its program and files `runedesk-app`. The installer of RuneDesk 0.1 ends every process called `RuneDesk.exe` and empties the folder of that name, and its package for Linux is called `runedesk`. So this one has a folder, a package and an uninstaller of its own. The name lives in `src/identity.rs`, and the files in `packaging/` use the same.
- While RuneDesk 0.1 is there on Windows, the shortcuts are called **RuneDesk (new)**. The old app has `RuneDesk`, and takes that along when someone removes it. The next version after that gets the plain name.
- The previews of 0.2.0 were called `runedesk-preview`. The installer, the packages for Linux and the updater take their place, and the library stays where it is.
- Removing a package leaves the library and the saved secrets alone.
- The installer for Windows is for one account and needs no administrator. If RuneDesk is open, the installer asks the person to close it, because their sessions would end otherwise.
- On Windows the program needs nothing else, not even the C runtime from Microsoft. Beside it is a newer console, for [pictures in the terminal](#pictures-in-the-terminal). The portable version is that same program in an archive, with a small file that says so. It uses the same library as an installed one.
- **The N editions of Windows lack Media Foundation** until somebody adds it. RuneDesk loads that library at its first use. Without it, remote desktops do without H.264, as on Linux.
- The program for Windows does not hold the paths of the computer that built it, because the name of an account would be in them.
- On Linux the packages need glibc 2.35, so Ubuntu 22.04, Debian 12, Fedora 36 or something newer. They ask the package manager for the libraries that the window needs.
- An AppImage cannot install the polkit policy. So the system cannot say who is there, as with every portable copy. Only a passkey or a security key can unlock RuneDesk then.
- If RuneDesk cannot start, it says why in a window of its own.
- The packages are not signed for the system, because the certificates cost money. Windows warns before it runs the installer. A Mac refuses to open the app until someone allows it in the system settings, under Privacy & Security.
- For the Mac there is one app for both processors, from macOS 11 on, in an archive.

## New versions

- RuneDesk looks for a new version when it starts and then once a day, and downloads it. Settings can turn that off, and have a button to look right away. GitHub sees the IP address and the version of RuneDesk, which the settings say.
- **Then it asks for a restart**, in a message that stays until someone closes it. Nothing is installed without that click. If sessions are open, RuneDesk asks once more. A session form with changes in it comes first.
- Whoever does not restart is asked again at the next start. The download is still there then.
- It does not install anything when it closes. The updater would open RuneDesk again right after someone closed it.
- A look or a download that fails says why in the settings, and can be repeated there.
- RuneDesk only accepts what the maintainer has signed. A version without that signature is not even announced. See [Publishing a release](building.md#publishing-a-release).
- It can replace a copy from the Windows installer, a portable copy whose folder is still whole, and an AppImage in a folder of the person.
- **Every other copy gets advice instead.** A package has to be replaced with the same kind of package: there is no package repository yet, so a command such as `apt upgrade` would find nothing. A Mac only lets a program replace itself if Apple knows who made it. A phone never does.
- The version from before comes back if the new one ends, or does not show the library within a minute. That includes a new version that cannot open the library. RuneDesk then says why, in a message that stays until someone closes it.
- Before a new version changes the format of the library, it makes a backup. If someone goes back to an older version, that one offers the backups it can read, and keeps the newer library under another name. What was changed since is only in the newer one.
- A preview takes the highest version on the release page. Every other version only looks at the latest one there.
- About shows the version, and the commit if GitHub built it.
- After an update, a hidden folder beside the program keeps the version from before until the next one. The uninstaller for Windows removes it.
- The updater is `fastframe-update`. `tests/update_rehearsal.rs` plays whole updates with real processes, a feed on the same computer and a made-up key, but without a window and with a stand-in for the installer.

## Moving from RuneDesk 0.1

- **People get the new app themselves.** The old one never offers it, because its updater would run a foreign installer without asking. It only says that there is a new one. Both can be installed at the same time.
- **The first start offers to import what is there.** It only reads the old file. Saved passwords and keys do not come along, so RuneDesk asks for each one when it first needs it.
- **Going back is possible, but nothing goes back with it.** RuneDesk 0.1 still has everything from the day of the import. It does not get what someone changed, added or saved in the new app since, secrets included. The welcome screen says so. The other way round is the same: a library that already has sessions takes no second import.
- **Removing the old app** leaves its data where it is, and the new app alone.

## One running copy, and internal errors

- **Starting RuneDesk again shows the window that is open**, also when it is minimized. That start never opens the library. There is one copy for each data folder, so RuneDesk 0.1 and the new app can run side by side. On Wayland no app may come to the front by itself, so the system only marks the window.
- If the first copy is closing, the new start waits up to six seconds for it and then opens a window of its own.
- **An error inside one connection ends that connection.** Its tab says so and can connect again. Everything else goes on.
- **An error while saving** saves nothing halfway. RuneDesk says that it happened and shows what is saved. What is locked stays locked.
- **An error in the window itself** closes RuneDesk. It ends the connections as usual and says why it closes.
- Each of these errors adds a line to `crashes.txt` in the data folder: the time, the version and the place in the source. The message is left out, because it could hold a host name or worse. Nothing is sent anywhere.
- There is no log of connections. RuneDesk 0.1 wrote host names into one that no screen mentioned. Here the tab says what went wrong.
- `tests/program.rs` starts two real processes. On a real Windows, a second start brought the minimized window back.

## A terminal on this computer

- **Local terminal** is the first line behind the + in the tabs. The search finds it too. Each one opens in a tab of its own, and nothing is saved.
- On Windows it starts PowerShell 7, or Windows PowerShell if that is not installed. On Linux it starts the shell of the account.
- For another program there is the protocol **Local** in the form of a session. **Program** there takes a program or a whole command line, such as `wsl -d Debian`. It is then a session like any other, with a folder and a star.
- It starts in the home folder, with the rights that RuneDesk has. A saved session can start the shell or program in another folder. Choose it with **Browse…** or enter a full path. Here too, `~` means the home folder.
- RuneDesk only checks that the folder is there when the terminal opens. A drive may come later. If the folder is missing, the tab names it and nothing starts.
- The end of the shell leaves its output in the tab, with **Start again**. Closing the tab ends the shell.
- It has no files or forwards. The bar measures this computer. Claude Code and Codex belong to the account running RuneDesk. Even a program such as `wsl -d Debian` changes neither.
- RuneDesk 0.1 has no such sessions, so a file from it that holds one is refused like any other unknown protocol.
- Tests start a real shell on Windows, on Linux and on a Mac.

## SSH keys on a security key

- A key file that `ssh-keygen -t ed25519-sk` or `-t ecdsa-sk` made works like any other, as the key file of a session or as the key in a shared login. The file only says where the key is. The device signs.
- The server is asked first whether it knows the key, so nobody touches a device for nothing.
- Keys made with `-O verify-required` also need the PIN of the device or a fingerprint. RuneDesk never saves a PIN.
- On Windows the system shows its own dialog, through `webauthn.dll`. On Linux RuneDesk talks to the device itself, over `hidraw`. The user needs access to it, which systemd grants by default to whoever sits at the computer.
- Not supported: making such keys, devices that only speak the older U2F on Linux, and signing without a touch.
- Never tried with a real device. The tests use one made of software, checked against python-fido2.

## One lock for the whole app

There is one lock for everything, and no separate vault with a lock of its own.

- **Lock RuneDesk** in the settings is off until someone turns it on. That needs someone to be verified, and so does turning it off.
- While it is on, RuneDesk asks as soon as it opens. Before someone is verified it shows no session and gives out no secret. A question that is canceled stays canceled until someone presses Unlock.
- It also locks with the Lock button, from the search, and after 5 to 60 minutes without input. "Only when RuneDesk opens" turns the last one off.
- Input in any window counts as activity, including keys sent to a remote desktop.
- A lock hides every session in every window. Only the main window asks who is there. Open connections go on. A connection that needs a saved secret waits until someone unlocks RuneDesk.
- Windows Hello, polkit, a passkey or a security key can unlock it. If none of them could, RuneDesk does not lock and cannot be told to.
- It is a gate and not encryption. Whoever can read the files of the account can read the library, but not the secrets, which DPAPI or the Secret Service protects.
- **Saved logins that several sessions share** are in the settings, under Shared logins. The form of a session can add and change them too. There is no search for them any more, and what searches for sessions does not find them.

## A passkey or security key

- Settings can add passkeys and security keys. Any of them can then unlock RuneDesk, reveal a secret, and turn off the check before each reveal, just like Windows Hello or polkit.
- A PIN or a fingerprint is always required. A touch alone is not enough.
- With a key, RuneDesk can also be locked where the system cannot verify anyone, such as a portable copy on Linux without the polkit action. That key cannot be removed while nothing else could unlock it.
- It is a gate, as Windows Hello is. The key encrypts nothing: secrets stay protected by DPAPI or the Secret Service.
- Adding and removing keys needs someone to be verified.
- Adding the first key needs no check where the system cannot verify anyone. A prompt that fails once, such as a busy Windows Hello, does not count as that.
- If the only key is lost and the system cannot verify anyone or its prompt does not work, **Forget all secrets** gets someone back in. It deletes every saved secret and passkey, ends all sessions and turns the lock off. Sessions, shared logins without their secrets, trusted servers and settings stay in the list.
- The library keeps the public key, a name and the identifier of each key, in the table `passkeys`.
- Never tried with a real device or a real Windows dialog.

## RuneDesk on a Mac

The same program is built for the Mac as well. It opens on Macs with both processors, but **nobody has used it on one yet**, so it is an experiment. Some automatic tests still fail there: a very long paste into a terminal on the Mac, a second start while RuneDesk runs, and some port forwards.

- Saved secrets are in the login keychain. macOS asks for consent after each new version, because without a certificate it takes every version for another program.
- Touch ID or the password of the account verifies people.
- Command takes the place of Ctrl in every shortcut that has Ctrl alone. In a terminal, Ctrl belongs to the program, and Option types characters such as @. It does not put an escape in front of them.
- On a remote desktop, what is pressed together with Command stays on the Mac.
- A terminal on the Mac is a login shell, so it finds what Homebrew installed. FreeRDP is looked for there too.
- Missing: passkeys and security keys, and new versions that install themselves.

## RuneDesk on a phone or tablet

The same program runs on Android 11 or newer and on iPhones and iPads with iOS 15 or newer. So a phone has the same library, connections and settings, and a change for computers is one for phones too. It opens on emulators and on a first real Android phone, but **has hardly been used on real devices yet**, so it is an experiment.

- **A tap opens a session**, because nobody taps twice on a phone. A long touch opens the menu that the right button opens elsewhere. Dragging scrolls, so sessions get into another folder with their menu, and keep the order that they have.
- **A row of keys sits below each terminal**: Esc, Tab, Ctrl, Alt, Paste, the arrows, and what a keyboard on a screen hides or lacks. Ctrl and Alt count for the next key. The button at its end hides the keyboard or brings it back.
- **A real keyboard** works on Android with Ctrl, Alt, Ctrl+C and Ctrl+V. Its keys do not pass through the app of the keyboard on the screen, which keeps some of them and would change their order. So it types what its layout has, and words in Japanese or Korean need the keyboard on the screen.
- In a terminal, dragging scrolls. A long touch selects a word, dragging on selects more, and lifting the finger copies it, whatever the settings say. A program that uses the mouse gets the taps.
- **On a remote desktop** a tap is a click, a long touch is one with the right button, and dragging drags. Two fingers turn the wheel. The keyboard of the phone opens with its button, because it would cover half of the picture. It types characters and not keys, so the layout on the server does not matter. The desktop keeps its size while the keyboard is there.
- **On a narrow screen** the files take the place of the terminal. An open grid stays together, but no new panes can join it. A tablet has room for both.
- The Back button and gesture of Android close what is in front, then lead to the list, and then out of the app. Open sessions go on.
- **The system can stop RuneDesk while another app is in front.** iOS pauses it after a few seconds, and Android can end it when it needs the memory. Connections do not last long then. RuneDesk does not ask for the right to run in the background. Android 11 also starts it again when someone switches between gestures and buttons.
- Saved secrets are in the keychain of iOS, or encrypted with a key that never leaves the Keystore of an Android device. So Android makes no backup of RuneDesk: the library would come back without its secrets.
- Fingerprint, face or the code of the device verify people.
- A phone has no SSH config of its own, so an import asks for the file. So does one on a computer without `~/.ssh/config`.
- A chosen key file is copied to where only RuneDesk can read it, because an app does not get to keep the place of a file. Downloads go to Downloads on Android, and into the folder RuneDesk in the Files app on an iPhone.
- **An app cannot replace itself**, so RuneDesk says when there is a new version and how to install it. The rule about the signature of the maintainer holds there too.
- For the iPhone, the app has no signature. Whoever installs it signs it with their own account at Apple, for example with AltStore or Sideloadly. With a free account that lasts seven days at a time. The App Store and TestFlight need a paid account for RuneDesk.
- Missing: Ctrl, Alt and the arrows of a real keyboard on an iPhone or iPad, terminals on the phone itself, a shared folder on remote desktops, passkeys and security keys, FreeRDP. On Android, TalkBack cannot read the window, because the library that draws it does not support that yet.

## What nobody has proven yet

The tests use the real interface without a window, real servers on the same computer, and invented data. These need people or devices that the tests do not have:

- Separate windows on Wayland and macOS, on two screens with different scales, and many of them at once. The tests run the code that draws each window. They have no window manager. A script has used real ones on Windows and X11, each with one screen.
- What a signed-in Claude Code reports and how its settings change when switching accounts. The tests use invented files and answers. On Windows the status script was tried with Git Bash and Codex answered with codex-cli 0.179.0. Using the local bar with both real accounts and changing shared workspaces still need a try.
- **On Windows:** Windows Hello, a real passkey and a real security key, the sound of a remote desktop, and moving the window to a monitor with another scale.
- **On Linux:** Wayland with a scale of 150%, polkit, a security key without root, sound, and FreeRDP from the menu.
- **On a Mac:** everything beyond opening the window.
- **On a phone:** a real device, its keyboard in other languages, and the prompts for a fingerprint or a face.
- Pictures from Claude Code and Codex with a real account, on a server and in long sessions. On Windows, Claude Code 2.1.354 and codex-cli 0.179.0 drew them in a terminal on this computer, with a made-up key and a stand-in for the model.
- Sixteen busy sessions on real servers at once, especially several remote desktops sharing a graphics card. The tests draw invented output in a window without a window manager.
- A screen reader, and hours of use without a break.

Reports about any of these are very welcome, also when it simply works.
