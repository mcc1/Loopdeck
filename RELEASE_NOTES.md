# Loopdeck 0.3.0

- **Settings window.** Set what every button and dial does without editing text files: click it in a picture of your Live S and choose from a list. Shortcuts can be recorded, tiles can be dragged to another place, and several steps can be put behind one button. Brightness, idle time and idle animation are there too. Open it from the tray menu or the Start menu. Your files keep their comments, and Loopdeck uses the changes as soon as you save. English and Traditional Chinese.
- **Template for plugins as a single `.exe`.** `examples\plugin-template-exe` builds a plugin that others can use without installing anything ([guide](https://github.com/mcc1/Loopdeck/blob/main/docs/07-writing-plugins.md)).
- **Christmas snow** as an idle animation: snow piles up around a snowman and a tree with a flashing star. Choose it in **Basic settings**, under **While idle**.
- Loopdeck uses far less memory: the Chinese font for the tiles took about 170 MB before.
- Changing the idle animation takes effect at once, also while one is running.
- Reloading the configuration no longer resets a brightness you changed with a dial or button.

Running the setup program updates an earlier version and keeps your configuration. It is not code-signed, so Windows may warn before it runs. For VS Code control, install the `.vsix`; the Chrome extension is in `Loopdeck\extensions\chrome`. Setup of both: [app bridges](https://github.com/mcc1/Loopdeck/blob/main/docs/06-app-bridges.md).

Tested on Windows 11 with a Live S. Other Loupedeck models are not supported. Dials have no long press. Profiles are still added and assigned to programs in the text files.
