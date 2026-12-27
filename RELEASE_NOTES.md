# Loopdeck 0.2.0

- **Setup program.** One download installs Loopdeck for your user account, without administrator rights, adds a Start menu entry and can start it at sign-in. Running a newer setup updates it and keeps your configuration. It also updates a 0.1.0 installation in `%USERPROFILE%\Loopdeck`.
- **Reminder when Logitech's software is in the way.** If `LogiPluginService` is using the Live S, Loopdeck shows a Windows notification that says how to close it, and connects by itself afterwards.
- **Clearer program names.** The files in `Loopdeck\bin` now say what they do and carry a description and version, also shown in Task Manager. `Loopdeck.exe` is the one to start; `loopdeck-core.exe` replaces `loopdeck-daemon.exe` for the command line. Existing plugin settings with the old names keep working.

The setup program is not code-signed, so Windows may warn before it runs. For VS Code control, install the `.vsix`; the Chrome extension is in `Loopdeck\extensions\chrome`. Setup of both: [app bridges](https://github.com/mcc1/Loopdeck/blob/main/docs/06-app-bridges.md).

Tested on Windows 11 with a Live S. Other Loupedeck models are not supported. Dials have no long press, and there is no graphical settings editor yet.
