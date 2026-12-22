# Security

This program runs with admin rights, so here is exactly what it changes and what it trusts.

## What installing changes

| What | Where |
|---|---|
| The program | `C:\Program Files\Bouncer\bouncer.exe` |
| Ctrl+Shift+Esc takeover | The `Debugger` value for `taskmgr.exe` under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options` |
| Starting without a prompt | Two scheduled tasks in a `Bouncer` folder |
| Start menu shortcut and uninstall entry | The usual machine-wide places |
| Your settings | `HKCU\Software\Bouncer` |

Uninstalling removes all of it. If another tool had already replaced the Task Manager, that is put back.

## Trade-offs to know about

- **No prompt means no prompt for anyone running as you.** Any program running under your account can
  open this app with admin rights. It can't choose what the app does: the command is fixed, the file
  is in a folder only admins can change, and Windows blocks ordinary programs from sending input to it.
- **Antivirus software may flag the takeover.** Malware uses the same registry value to block tools.
  You can switch it off in Settings.
- **Settings are only numbers and column layouts.** They are stored where ordinary programs can write,
  so nothing in them is ever run or used as a path.
- **Things you open from the app run without admin rights**, unless you ask for admin in the Run dialog.

The app makes no network connections. "Search the web" opens your browser.

## Reporting a problem

Please use GitHub's private vulnerability reporting on this repository's Security tab, not a public issue.
