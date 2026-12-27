# Loopdeck 0.5.0

- **Your AI conversations, day by day** (example plugin). A page lists the conversations of Codex, Claude and Google's `agy` that are on this computer, with their state: running, waiting for you, done, idle or closed. A tap opens the conversation. Nothing has to be bound by hand, and each service can be switched off. It needs Python 3.11 or newer; how to add it: [AI Sessions](https://github.com/mcc1/Loopdeck/blob/main/examples/ai-sessions/README.md).
- **Swipes can run a function.** A page or folder can give a swipe to the left or right to any action, also one of a plugin. Without that, a swipe changes the page as before. For now this is set in the profile file, not in the settings window.
- **Changed: a swipe no longer presses the tile where it begins.** Plugin tiles now react when you lift your finger, or after the long-press time when you hold them. Plugins get `press` at that moment, not when the finger lands.

The AI page replaces the earlier example that showed two bound conversations.

Running the setup program updates an earlier version and keeps your configuration. It is not code-signed, so Windows may warn before it runs. For VS Code control, install the `.vsix`; the Chrome extension is in `Loopdeck\extensions\chrome`. Setup of both: [app bridges](https://github.com/mcc1/Loopdeck/blob/main/docs/06-app-bridges.md).

For Windows 11 and the Live S. The AI page and the new swipes passed the automatic tests but have not been tried by hand on the device yet. Other Loupedeck models are not supported. Dials have no long press. New profiles are still added as text files.
