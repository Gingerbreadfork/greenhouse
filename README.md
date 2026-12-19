<div align="center">
  <img src="src-tauri/icons/128x128.png" width="76" alt="">
  <h1>Greenhouse</h1>
  <p><strong>A torrent client for Linux and Windows that looks good<br>
  and keeps everything a click or a keystroke away.</strong></p>
  <br>
  <br>
  <img src="docs/screenshots/main.png" width="100%" alt="The Greenhouse window, showing a list of torrents downloading and seeding">
</div>

Greenhouse is a native desktop app. A Rust core built on
[librqbit](https://github.com/ikatson/rqbit) does the BitTorrent work; a
Svelte 5 interface runs in a [Tauri](https://tauri.app) window. The result is a
package of around 9 MB on Linux that starts instantly and uses your system's own
web view, not a bundled browser.

Progress is drawn as the row itself, a wash to the point reached with a lit
leading edge, so a list of torrents reads as one living system at a glance.
Download is always teal, upload always amber, everywhere in the app.

---

## Tracker packs

Most clients make you paste a tracker list into every torrent, one at a time.
Greenhouse makes it a setting you configure once.

A **pack** is a saved list of trackers with a name. Turn one on and every
torrent and magnet you open from then on gets those trackers attached. No
dialog, no pasting.

<img src="docs/screenshots/tracker-packs.png" alt="The tracker packs screen, with three packs and a master switch" width="100%">

**Automatic for everything new.** One switch decides whether enabled packs are
attached to each new torrent. The add sheet shows the running count before you
commit, so you always know what is about to be attached.

**Per-torrent editing.** The *Trackers* tab stages additions and removals as a
delta and shows `+4` before you save. Applying re-attaches the torrent in
place: same destination, same file selection, nothing re-downloaded.

<img src="docs/screenshots/torrent-trackers.png" alt="The trackers tab for a torrent, with four newly staged trackers highlighted" width="100%">

**Apply to everything at once.** *Apply to existing torrents* pushes a pack, or
every enabled pack, onto every torrent already in the session. Select several
torrents first and it applies to just those.

**Keep packs current.** Give a pack a source URL, a raw list such as
[ngosang/trackerslist](https://github.com/ngosang/trackerslist), and *Update
from source* refetches it.

**See which still answer.** *Check trackers* asks every tracker in a pack
whether it is there, over the same network interface your torrents use or
through your proxy, and shows which answered and how quickly. The ones that did not can be removed in
one click, though a single miss may only be a busy tracker, so that is left to
you.

Pasted lists can be separated by newlines, commas or spaces. Comments and
anything that is not an `http`, `https`, `udp`, `ws` or `wss` URL are dropped,
and duplicates are removed case-insensitively.

**See what each tracker says.** The *Trackers* tab lists every tracker of a
torrent with how its last announce went: working, turned down in the tracker's
own words, no answer and why, or not tried yet, and when. Opening the tab also
asks each tracker how many seeders and leechers it counts. That is a scrape,
which registers nothing with the tracker. It is sent only when you open the
tab or ask again, over the network interface your torrents use or through your
proxy, and a tracker that keeps no counts simply shows none.

**Find the torrents in trouble.** A torrent none of whose trackers work, because
they turned it down or did not answer, carries a small mark in the list with
what the tracker said, and *Tracker problems* in the sidebar gathers them with a
count.
It is there only while there are some, and it combines with the other filters.
"Unregistered torrent" and its many spellings are read as the tracker no
longer knowing the torrent; anything else is shown word for word. A torrent
with one working tracker is not a problem, whatever the others say, and neither
is one that is paused or has yet to announce. All of it comes from the announces the engine
makes anyway. Greenhouse never sends one of its own to find out, so looking
cannot upset a private tracker.

**Replace a tracker everywhere.** When a passkey changes or a tracker moves,
*Replace a tracker…* rewrites its address in every torrent that has it, or in
the ones you selected: type the text to find and what to put in its place. It
can also take a tracker off every torrent that has it, whole. Before anything
changes you see how many torrents and trackers are affected, how many of the
torrents are private, and addresses before and after. Torrents are changed one
after another, each put back in place without its files being checked again.
One that cannot be changed keeps the trackers it had, and one caught out of
the list by quitting is put back at the next launch. An edit that would leave
something that is not a tracker address is refused for that torrent and said
so.

**Private torrents are left alone.** A torrent whose metainfo carries the
private flag is only ever announced to the trackers it came with. Packs are
not attached when it is added, *Apply to existing torrents* skips it and says
so, and the add sheet and the *Trackers* tab both point it out. A magnet link
cannot say whether it is private until its metadata arrives, so packs are
decided then. Replacing a tracker is an edit you make yourself, so it reaches
private torrents too, after telling you how many, and it never leaves one
without a tracker. When a private torrent lists several trackers the engine
announces it to one of them, and the *Trackers* tab shows which.

---

## Labels

A **label** is a name you give to torrents so you can find them and act on them
together: *Films*, *Linux ISOs*, the site they came from. A torrent carries one
label at a time.

**Filter by label or by tracker.** Under the state filters, the sidebar lists
your labels and the tracker hosts your torrents are on, each with a count. Pick
one to narrow the list. It combines with the state filter and the search bar,
so *Seeding*, *Linux ISOs* and one tracker host together show exactly that.
Hosts that only come from your tracker packs are listed after the ones torrents
arrived with, since packs end up on nearly everything. The list can be sorted
by label too.

**Its own folder.** Give a label a folder and torrents added with it are saved
there. Pick the label in the add sheet and the destination follows, unless you
have already chosen one by hand.

**Its own seeding limits.** A label can stop seeding at its own ratio, after
its own number of hours, or never, whatever the limits in Settings say. Either
limit can be left to follow Settings.

**Given by tracker.** List tracker hosts on a label and a new torrent that
arrives with a tracker on one of them gets the label without being asked,
whether it came through the add sheet, a feed or the watch folder. Only the
host counts, not the scheme, the port or the path, and trackers attached from
your packs do not count. A torrent URL names its trackers only once it has
been fetched, so that one is decided when its details arrive. Private torrents
are labelled like any other, since a label changes nothing about where a
torrent is announced. A feed can also name the label for everything it adds.

**Changing your mind.** Right-click one torrent or a whole selection to give it
a label or take one away, or use the details panel. Files are never moved on
their own: a torrent stays in the folder it was added to, and when its new
label has a folder Greenhouse offers to move the files there. Deleting a label
clears it from its torrents and touches nothing else.

---

## Adding torrents

<img src="docs/screenshots/add-torrent.png" alt="The add torrent sheet, showing the tracker count and destination" width="100%">

The search bar doubles as the add bar: paste a magnet link and it is recognised
as you type. You can also drop `.torrent` files anywhere in the window, open a
torrent URL, or paste a bare info hash.

Before anything downloads you get the destination, the file list, and the
tracker count. Magnet metadata resolves in the background while the rest of the
sheet stays usable, so you can hit *Add* before it finishes. A magnet whose
peers are slow to answer waits at the top of the list and is added the moment
its details arrive; you can stop it from there at any time. Waiting magnets
are remembered when you quit and carry on looking at the next launch.

**Watch folder.** Name a folder and any `.torrent` file saved into it is added
with your defaults, then renamed so it is not picked up twice.

**Feeds.** Follow an RSS or Atom feed and new releases are added as they are
published, filtered by words a title must or must not contain, or by a regular
expression, each feed into its own folder and under its own label if you like.
*One copy of each episode* reads the season and episode from titles such as
`S01E02`, `1x02` or `Show - 02` and skips later releases of the same one from
other groups. A feed's existing backlog is never downloaded on its own; add any
listed item by hand.

**Add without asking.** Turn on *Add new torrents without asking* in Settings
and magnets and `.torrent` files are added straight away with your saved
folder, tracker packs and skipped file types, with no sheet in between.

**Skip file types.** Extensions you list (`exe`, `msi`, `bat` and friends by
default) arrive unticked, with a note saying why and a one-click way to include
them. An `.exe` buried in a torrent is not downloaded unless you ask for it.

---

## Everything else

**Managing.** Select many torrents by dragging across them, or with
<kbd>Shift</kbd> and <kbd>Ctrl</kbd> click, then pause, resume, label, move,
add trackers to, or remove them together. Hold <kbd>Shift</kbd> while dragging
to add to the selection, or <kbd>Ctrl</kbd> to flip the rows you cross.
Removing without deleting files can be undone straight from the notification.

**Queue.** Download a few at a time and seed a few at a time; the rest wait
their turn and say so in the list. Torrents you paused yourself are never
touched by the queue.

**Seeding limits.** Stop seeding at a ratio, after a number of hours, or
whichever comes first. A label can set limits of its own. Upload totals are
kept across restarts, so the ratio you see is the real one.

**Files.** Choose what to download before starting and change it later, with a
filter for torrents that hold hundreds of files. Unfinished downloads can live
in a separate folder and are moved to their real destination on completion.

**Move to…** Right-click one torrent or a selection and choose a folder, and
its files move there. Only the torrent's own files go, so one that sits in
your downloads folder among everything else leaves the rest alone, and a
folder is removed only if the move emptied it. Nothing is touched if a file of
the same name is already there or the other disk is short of room; you are
told why. Several torrents take the disk in turn. Each comes back as it was,
paused or running, with its label, its place in the queue and its totals, and
without every file being checked again. A download still in the incomplete
folder is not moved now: it goes to the new folder when it finishes. A move
cut short by quitting is finished at the next launch.

**Disk space.** Downloads pause when the disk they are writing to has less
than a gigabyte free, or the amount you set, and carry on once there is room.

**Play while it downloads.** Hit play on a video or audio file and it opens in
mpv, VLC or the player you name, before the download is done. The part being
watched is fetched first, so you can start a film seconds after adding it.

**Activity.** A dated record of what was added, finished, moved, stopped
seeding, had its trackers rewritten or failed, and what asked for it: you, a
feed, the watch folder, a program using remote control or a magnet that
waited for peers.

**Watching.** A per-torrent inspector with progress, peers, per-file progress
and trackers. Its piece map shows what has arrived, what is still to come and
what belongs to files you skipped, and lights each piece up as it lands. A live
throughput graph that starts when the first byte moves, not when the app
launches.

<img src="docs/screenshots/statistics.png" alt="The statistics page, with session totals and a throughput chart" width="100%">

**Network.** Port, UPnP, transport and per-torrent peer limits. Speed limits
that apply the moment you set them, and stay as they are when the engine
restarts; the rest apply with one button, which restarts the engine in place
without relaunching. With no peer limit set, each
torrent uses fewer peers when the system allows only a few open files. DHT and
local peer discovery are on.

**Slow limits.** A second pair of speed limits, for a video call or the
working day, so you do not have to retype numbers. Switch to it from the top
bar, the tray menu or with <kbd>Ctrl</kbd> <kbd>L</kbd>, and back the same way.
While it is on the top bar says so, and it is still on the next time
Greenhouse starts. Either limit of the pair can be left empty, so slow can mean
uploads held back and downloads left free.

A schedule can do the switching: pick the days, and a time to start and to
end by your computer's clock. An end before the start is the next day's, so
22:00 until 07:00 on Friday runs into Saturday morning. Switch by hand in
between and your choice holds until the schedule next starts or ends, and the
top bar says when that is. Greenhouse started in the middle of a slow spell
starts slow. When the clocks change, or the clock is set, the schedule goes by
the time the clock then shows. Both pairs are for all torrents together.

**Blocklist.** Point Greenhouse at a P2P-format blocklist, plain or gzipped,
and peers on it are refused. The list is downloaded again each day and used
from the next time the engine starts; the statistics page counts what it
turns away.

**VPN kill switch.** On Linux, tie Greenhouse to one network interface and
torrent traffic never falls back to your normal connection. If that interface
is missing at launch, traffic is blocked rather than rerouted. Connections
through a proxy are the exception: they are not tied to the interface.

**SOCKS5 proxy.** Give Greenhouse a SOCKS5 proxy, with a username and password
if it asks for them, and connections out to peers and to HTTP trackers go
through it. So do feeds, tracker lists, the blocklist download and the checks
of HTTP trackers. *Test* tries the proxy from your machine and tells you
whether it answered, refused the connection, turned the login down or is not
a SOCKS5 proxy at all. UDP trackers, DHT, local peer discovery and incoming
connections do not go through it, and names are looked up on your machine.
Settings says so beside the switch.

On Linux, *Use nothing but the proxy* turns the rest off: no DHT, no local
peer discovery, no UPnP, no listening port, and UDP trackers are left out and
shown as not used. Peers then come from HTTP trackers alone, so a torrent
whose trackers are all UDP is marked in the list instead of stalling quietly,
and a magnet link needs an HTTP tracker to get started. Nothing is taken off a
torrent: turn the switch off and its UDP trackers are in use again.

**In the background.** Let Greenhouse keep running when you close its window,
with a tray icon where the desktop shows one, and start it quietly at login.
The tray menu shows the current speeds, can pause or resume everything, and
switches the slow limits.
Opening it again from your apps brings the window back.

**Desktop fit.** Registers as a handler for magnet links and `.torrent` files,
with a second launch handing the link to the running window. Remembers its size
and position. Desktop notification when a download finishes, with a button to
test it.

---

## Remote control

Sonarr, Radarr, Prowlarr, autobrr and cross-seed do not know Greenhouse, but
they all know how to drive qBittorrent. Turn on *Remote control* in Settings
and Greenhouse answers the part of qBittorrent's Web API those tools use, so
it can sit where qBittorrent would. It is an API only: no web page is served.

**Pointing Sonarr at it.** In Settings, turn on *Let other programs control
Greenhouse* and give it a username and a password. In Sonarr, add a download
client of the kind *qBittorrent* with host `127.0.0.1`, port `8073`, that
username and password, and a category such as `tv-sonarr`. *Test* makes the
category, which in Greenhouse is a label. Radarr, Prowlarr and autobrr are set
up the same way. A Sonarr in a container or on another machine cannot reach
`127.0.0.1`: turn on *Allow other devices on the network* and give it this
computer's address.

**What a client gets.** A torrent it adds goes the way the watch folder's and
the feeds' do: tracker packs on public torrents only, skipped file types, the
queue, the incomplete folder, and a label by tracker when it names no
category. The activity log says which program asked, by the name it gives
itself, and records what a client removed. It can pause, resume, remove with
or without the files, change the category and move a torrent to another
folder, which is the same move as *Move to…*. The save path and content path
it reads are where the files are at that moment, in the incomplete folder
included. A torrent whose magnet link is still looking for its details is
listed as fetching metadata.

**Categories are labels.** Making a category makes a label, its save path is
the label's folder, and removing it deletes the label and leaves the files.
Labels are told apart without regard to case, so `tv` and `TV` are one
category, listed under the label's own spelling. Give the client that
spelling. Tags a client sets are kept for it and given back, and are not shown
in Greenhouse.

**Seeding limits are Greenhouse's.** A ratio or seeding time a client sends
with a torrent is not held. Each torrent reports the limit that is in force
for it, from Settings or from its label, so a client that waits for seeding
to end before it removes a download waits for that one. Set the limit on the
label the client's category is.

**What is not there.** Greenhouse answers as qBittorrent 4.6.7, Web API
2.9.3, the last before pausing was renamed stopping, and takes the newer
names as well. `sync/maindata` is not answered, so phone apps and web
interfaces that live on it do not work. Some calls are taken and answered
with nothing done, because Greenhouse has no such thing: rechecking, which
happens anyway when a torrent is added, announcing again, which the engine
does by itself after a failure, queue priority, share and speed limits for
one torrent, content layout, skipping the check of existing files, and
changing preferences. A forced start starts the torrent in its turn in the
queue. Anything else answers 404. cross-seed needs `useClientTorrents`, since
there is no qBittorrent folder of torrent files for it to read, and to inject
beside existing files it needs the incomplete folder off.

**What keeps it safe.**

- It is off until you turn it on, and cannot be on without a username and a
  password. Nothing is let in without logging in, from this computer or any
  other.
- It listens on `127.0.0.1` alone unless you allow other devices, and then on
  IPv4. Nothing is encrypted, the password included, so that is for a home
  network you trust. For anything beyond it, put a reverse proxy with HTTPS
  in front or reach Greenhouse over a VPN.
- The password is kept as a salted PBKDF2-SHA256 hash of 600,000 rounds, in
  `remote-password.json` beside the settings, and is never shown again.
  Changing it logs every client out. A session ends after an hour unused.
- Five wrong logins from one address and it is turned away for half an hour.
  Behind a reverse proxy every client counts as the proxy's address.
- A request is answered only if it was sent to this computer's own address
  or to a name you listed, and one that says it comes from another website is
  refused. No website is given leave to call it. A page in your browser
  cannot drive Greenhouse, by a name it points here or any other way.
- Requests, uploads, sessions and connections are bounded in size and
  number. A folder a client names has to be a full path without `..`, and
  deleting removes a torrent's own files and nothing beside them.
- It is a control port. It is not tied to the VPN interface and does not go
  through the proxy. The port is `8073` unless you choose another, so
  qBittorrent can keep its `8080`, and changing it does not restart the
  engine. If the port is taken, Settings says so and the rest carries on.

---

## Using it from the keyboard

The whole list is a single tab stop and the arrow keys move within it, so the
app is fully reachable without a mouse. Press <kbd>?</kbd> for this list in the
app.

| Key | What it does |
| --- | --- |
| <kbd>Ctrl</kbd> <kbd>F</kbd> | Jump to the search bar |
| <kbd>↑</kbd> <kbd>↓</kbd> | Move through the list |
| <kbd>Shift</kbd> <kbd>↑</kbd> <kbd>↓</kbd> | Extend the selection |
| <kbd>Ctrl</kbd> <kbd>A</kbd> | Select everything in view |
| <kbd>Enter</kbd> | Show or hide the details panel |
| <kbd>Space</kbd> | Pause or resume |
| <kbd>Delete</kbd> | Remove |
| <kbd>Shift</kbd> <kbd>Delete</kbd> | Remove and delete the downloaded files |
| <kbd>Esc</kbd> | Clear the selection, or close a panel |
| <kbd>Ctrl</kbd> <kbd>O</kbd> | Choose a torrent file |
| <kbd>Ctrl</kbd> <kbd>V</kbd> | Paste a magnet link into the search bar |
| <kbd>Ctrl</kbd> <kbd>L</kbd> | Switch the slow speed limits on or off |
| <kbd>Ctrl</kbd> <kbd>Q</kbd> | Quit |

Double-click opens a torrent's folder. Right-click opens the full menu,
including *Move to…*, *Copy magnet link* and *Save torrent file*, which writes
out the `.torrent` with the trackers the torrent has now. Select several and each gets
its own file in the folder you choose.

---

## Themes

Night, Day, or follow the desktop, plus six accents, compact rows, and a
reduced-motion switch that turns off every transition.

<img src="docs/screenshots/light-theme.png" alt="The same window in the light theme" width="100%">

---

## Installing

Grab a `.deb`, `.rpm` or `.AppImage` for Linux, or the `-setup.exe` installer
for Windows, from
[Releases](https://github.com/Gingerbreadfork/greenhouse/releases), or build your
own.

The Windows installer registers Greenhouse for magnet links and `.torrent`
files. It is not code-signed, so SmartScreen warns the first time it runs;
choose *More info*, then *Run anyway*.

Greenhouse looks for a newer release when it starts and every six hours, and
offers to install it. Settings can make that automatic, or turn the check off.
Every package is signed and the signature is checked before anything is
installed; a `.deb` or `.rpm` update asks for your password, since it goes
through the package manager.

On Linux, to make Greenhouse the handler for magnet links:

```bash
xdg-mime default Greenhouse.desktop x-scheme-handler/magnet
xdg-mime default Greenhouse.desktop application/x-bittorrent
```

### Building

You need Node with pnpm and a Rust toolchain. On Linux you also need the
Tauri v2 dependencies with their development headers: `webkit2gtk-4.1`,
`gtk3`, `libsoup3`, `libayatana-appindicator3`, `librsvg2` and `openssl`.

```bash
pnpm install
pnpm app          # run it in development
pnpm app:build    # Linux: .deb, .rpm and .AppImage in src-tauri/target/release/bundle
pnpm tauri build  # Windows: an installer in src-tauri/target/release/bundle/nsis
```

On Linux, `app:build` also leaves a standalone binary at
`src-tauri/target/release/greenhouse`. CI builds the Linux packages and the
Windows installer on every push to main as workflow artifacts, and attaches
them to each GitHub release when it is published, together with the
`latest.json` the updater reads.

Packaging signs each file for the updater, so it needs the private key in
`TAURI_SIGNING_PRIVATE_KEY` (the key itself or a path to it) and its password
in `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. CI takes both from repository secrets.

<details>
<summary>Why <code>app:build</code> rather than <code>pnpm tauri build</code></summary>

The AppImage step needs two environment variables on a current Linux
distribution, and `app:build` sets both:

- `ARCH=$(uname -m)`: the AppDir ends up with both `lib/` and `lib64/`, and
  `appimagetool` refuses to guess an architecture from that.
- `NO_STRIP=true`: the `strip` shipped inside `linuxdeploy` predates the
  `.relr.dyn` relocation sections current toolchains emit, and fails on every
  GTK and WebKit library it touches. The Greenhouse binary is still stripped,
  by `strip = true` in the release profile.

The AppImage is around 108 MB because it carries GTK and WebKit. The `.deb` and
`.rpm` are about 9 MB each, linking against the system copies.

</details>

---

## Working on it

The interface runs in an ordinary browser against fixtures, with no torrent
engine and no network. This is how the design was built and reviewed.

```bash
pnpm preview:dev     # http://localhost:4173
                     # ?empty=1 first-run state · ?idle=1 no traffic · ?slow=1 slow start
                     # ?proxy=1 behind a proxy · ?proxy=only with nothing but the proxy
                     # ?limits=slow slow limits on · ?limits=clock on by a schedule
                     # ?remote=on remote control listening · ?remote=lan for other devices too
                     # ?remote=taken with its port in use
```

`vite.preview.config.ts` aliases the Tauri APIs to mocks in `preview/mocks`, so
the real components run against `preview/fixtures.ts`.

```bash
pnpm check                               # Svelte and TypeScript
pnpm test                                # the interface, against the preview mocks
cd src-tauri && cargo test               # magnet parsing, tracker merging, file moves,
                                         # and the frontend/backend command contracts
cd src-tauri && cargo run --example engine_check
```

`engine_check` is an end-to-end check against a real public torrent: it fetches
a `.torrent`, parses it without downloading anything, confirms injected
trackers are attached, and prints live swarm stats for 30 seconds.

### Layout

```
src/                     Svelte 5 interface
  lib/store.svelte.ts    app state; the backend pushes a snapshot every 900ms
  lib/components/        one file per surface
  **/*.test.ts           Vitest, run against the preview mocks
src-tauri/src/
  engine.rs              librqbit session and the DTOs the interface reads
  commands.rs            the Tauri command surface
  supervisor.rs          queue limits, the disk guard, moves, notifications
  relocate.rs            moving one torrent's files out of a shared folder
  resume.rs              what the engine had verified, kept across a re-add
  settings.rs            settings and tracker packs, stored as JSON
  torrentsrc.rs          magnet parsing and tracker-list handling
  trackercheck.rs        asking a pack's trackers whether they answer
  announces.rs           how the engine's own announces went, read from its log
  scrape.rs              asking a tracker for seeder and leecher counts
  trackeredit.rs         rewriting or removing a tracker across torrents
  proxy.rs               the SOCKS5 proxy: its address, and the test that it answers
  feeds.rs, watch.rs     feeds and the watch folder
  stream.rs              the local server players stream unfinished files from
  seeding.rs             seeding limits and upload totals
  speed.rs               the two pairs of speed limits, and the switch and schedule between them
  labels.rs              labels, and which torrent carries which
  remote/                remote control: the qBittorrent Web API for other programs
    mod.rs               its settings, and starting and stopping the listener
    auth.rs              the password hash, sessions and the lockout
    guard.rs             the cap on connections and on how long one may idle
    http.rs              which requests are let in, and how forms are read
    api.rs               each call, over the function the interface uses
    tags.rs              the tags clients set
  activity.rs            the activity log
  background.rs          tray icon, running with the window closed, start at login
  activation.rs          raising the window with the desktop's activation token
  fdlimit.rs             the open file limit, raised at startup
preview/                 fixtures and API mocks for browser-based design work
.github/workflows/       CI, and the packaging that runs on a release
```

Settings live in `~/.config/greenhouse/settings.json`, with the hash of the
remote control password beside them. Session state and a copy of each
torrent's source file live in `~/.local/share/greenhouse/`. On Windows both
live under `%APPDATA%\greenhouse`.

---

## What it cannot do

**Protocol encryption (MSE/PE) is not supported.** librqbit does not implement
it (its handshake sets only the extension-protocol bit), so Greenhouse does not
offer a setting that would pretend otherwise. You can choose between TCP and
uTP, which is a real connection-level choice, but it is not encryption. If your
ISP or tracker requires encrypted peer connections, Greenhouse is not the right
client for you yet.

**A proxy does not carry everything.** A SOCKS5 proxy takes the connections
Greenhouse makes over TCP, which is peers and HTTP trackers. The engine cannot
send UDP through one, so UDP trackers, DHT and local peer discovery go out
directly, and incoming connections arrive at your own address as they always
did. Host names, the proxy's and the trackers', are looked up by your
machine's own resolver and not by the proxy. *Use nothing but the proxy*
closes all of that except the name lookups, and only on Linux: on Windows
there is no way to hold UDP trackers back, so the switch is not offered.
Looking for a new version of Greenhouse never goes through the proxy.

A proxy username or password has to be one the engine can send as it is
written, which rules out spaces and a few characters such as `@`, `:`, `/`
and `%`. Greenhouse refuses one when you type it and says which character. A
proxy given as a bare IPv6 address cannot be used; give its host name or its
IPv4 address.

**Remote control is not all of qBittorrent, and is not encrypted.** It
answers the calls that Sonarr, Radarr, Prowlarr, autobrr and cross-seed make,
and not `sync/maindata`, RSS, search or the rest, so a phone app or web
interface made for qBittorrent will mostly not work with it. Seeding limits
set for one torrent by a client are not held. It speaks plain HTTP and has no
TLS of its own, and other devices reach it over IPv4 only.

**Speed limits are not set per torrent.** The two pairs of limits cover all
torrents together. The engine cannot change one torrent's limit while it
runs, so Greenhouse does not offer limits for a torrent or a label.

---

## Credits

[librqbit](https://github.com/ikatson/rqbit) does the BitTorrent work.
[Tauri](https://tauri.app) provides the window, [Svelte](https://svelte.dev) the
interface, and [IBM Plex](https://www.ibm.com/plex/) the type.

Screenshots show the real interface running against sample data.

---

## License

[MIT](LICENSE).
