# Loopdeck 0.5.1

Fixes for crashes. If you use the snow animation, please update.

- **Snow no longer ends Loopdeck.** In 0.3.0 to 0.5.0 a snowflake that landed exactly at the left edge could stop the whole program, and the Live S stayed disconnected until you started it again.
- **Loopdeck starts again after a crash.** It is back within a few seconds and shows a Windows notification. If it crashes four times in ten minutes, it stops and says so. The reason is in `%LOCALAPPDATA%\Loopdeck\logs\daemon.log`.
- **A colour with letters such as `紅色` or `é` no longer ends Loopdeck.** In a configuration it is now reported as invalid, and from a plugin it is ignored.

New in 0.5.0, if you skipped it: [AI conversations day by day, and swipes that run a function](https://github.com/mcc1/Loopdeck/releases/tag/v0.5.0).

Running the setup program updates an earlier version and keeps your configuration. It is not code-signed, so Windows may warn before it runs.

For Windows 11 and the Live S. Other Loupedeck models are not supported. Dials have no long press. New profiles are still added as text files.
