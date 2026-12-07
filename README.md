# chrome-monitor

A macOS menu bar app that shows the headless Chrome instances on this machine. A coding agent
starts a headless Chrome to drive a web app through the Chrome DevTools Protocol (CDP), and the
Chrome can stay after the agent ends. When Chrome renders WebGL on the CPU (SwiftShader), one
forgotten instance can use several CPU cores. The app shows each instance, the agent that uses it,
and a live image of its page.

The menu bar shows the Chrome logo and the number of instances. The logo has color while an
instance is active, and gray tones at other times. Click the icon to show the list. Right-click the
icon to show the menu with the Quit command.

Each card in the list shows a live image of the first page through the CDP screencast, the profile
name, the status, the agent that uses the instance, the URL of the first page, the pid, the CDP
port, the idle time, and the CPU of all the Chrome processes of the instance. A bar shows the CPU:
each line is 10% of one core, and the lines above one core are orange. The tooltip of a card shows
the exact CPU, the uptime and each page. Click a card to open a separate window with a large live
image. Click the card again to close the window. The app keeps the position and the size of each
window in `~/Library/Application Support/chrome-monitor/windows.json`, by the profile name.

Move the pointer over a card to show the STOP button. Click it two times to send SIGTERM to the
browser process of the instance.

The app counts a process as an instance when it is the browser process of Chrome, Chromium or
chrome-headless-shell, and it runs headless. The app runs `ps` every 2 seconds. It connects a
screencast to an instance only while the list, the window or the activity card of the instance
shows.

## Activity and agents

The app reads the TCP sockets of the browser process of each instance 20 times a second, through
`proc_pidfdinfo`. Each connection to the CDP port that the last read did not see is an activity.
For each new connection, the app finds the process that has the client side of the connection. Then
it examines the parents of that process. When a parent has the file
`~/.claude/sessions/<pid>.json`, the agent is the name of that Claude Code session. Otherwise the
agent is the name of the client process. The app ignores the connections of each process whose
name starts with `chrome-monitor`.

A connection that opens and closes between two reads stays unseen. The app also keeps a CDP
connection to each browser and receives the `Target.targetInfoChanged` event of each attach to a
page. This catches most short connections. While a screencast of this app is attached to the page,
Chrome sends no event for a second client.

An instance is active while a client is connected, and for the idle time after the last activity.
The idle time of a card starts with "≥" when the app saw no activity since it started: the real
idle time can be longer.

An instance that uses `--remote-debugging-pipe` has no CDP port, so the app cannot show its image or
its activity.

## Activity cards

While an instance is active, a small card shows near a corner of the screen. The card moves onto the
screen from the side of its corner. In the "Tuck after a delay" mode, the card moves back after the
tuck delay, until only a part of the card stays on the screen. Move the pointer over the card to
show all of it. The card moves off the screen when the instance becomes idle. The LED on the edge
of the card blinks after each new connection, each attach and each change of the page image. Click
the card to open or close the window of the instance.

Click SETTINGS in the list to change these values. The app keeps them in
`~/Library/Application Support/chrome-monitor/settings.json`.

| Setting | Default |
|---------|---------|
| Show an activity card | on |
| Corner | bottom right |
| Card width | 300 pt |
| While active | tuck after a delay |
| Tuck delay | 5 s |
| Tucked part on the screen | 25% |
| Idle after | 30 s |


## Use

The app runs only on macOS. It needs Rust 1.95 or later.

```sh
cargo build --release
./target/release/chrome-monitor list   # print the instances and their clients, and exit
./target/release/chrome-monitor        # show the menu bar icon
```

## Service

`service install` copies the binary to `~/.local/share/chrome-monitor/bin/chrome-monitor`, so that
a later `cargo build` does not change the installed app. It writes the agent file
`~/Library/LaunchAgents/io.membrane.chrome-monitor.plist` and starts the agent. launchd starts the
app at login and after a crash. The Quit command stops the app until the next login. To upgrade
the installed app, run `service install` again from the new build.

```sh
./target/release/chrome-monitor service install
chrome-monitor service status
chrome-monitor service restart
chrome-monitor service uninstall
```

The app writes its log to `~/Library/Logs/chrome-monitor.log`.

## License

The code uses the MIT license (see `LICENSE`). The fonts in `fonts/` are Karla and JetBrains Mono NL.
They use the SIL Open Font License 1.1 (see `fonts/OFL-Karla.txt` and `fonts/OFL-JetBrainsMono.txt`).
