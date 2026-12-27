# SwiftGet

A download manager for Linux and Windows, with a browser plugin, and a file download manager for Android that
can send links to the computer.

## Install on Linux (Debian/Ubuntu)

1. Build the installer: `docker/package-linux.sh`
2. Install it: `sudo apt install ./target/desktop/release/bundle/deb/SwiftGet_0.1.0_amd64.deb`
3. Open SwiftGet once. This connects it to Chrome, Chromium, Edge and Brave. After installing
   another browser, open SwiftGet again.

Everything videos need (yt-dlp, FFmpeg and Deno) is included.

Or run `target/desktop/release/bundle/appimage/SwiftGet_0.1.0_amd64.AppImage` without installing. It
copies the plugin to `~/.local/share/app.swiftget.desktop/extension`. If you move the file, open it once more.

## Install on Windows 10 or 11

1. Build the installer on Linux: `docker/package-windows.sh`
2. Copy `target/windows/x86_64-pc-windows-gnu/release/bundle/nsis/SwiftGet_0.1.0_x64-setup.exe` to
   the PC and run it. It is not signed, so Windows may warn about an unknown publisher.
3. Open SwiftGet once so it connects to your browsers.

## Add the browser plugin

1. Open `chrome://extensions` (`edge://extensions` or `brave://extensions`).
2. Turn on **Developer mode**.
3. Choose **Load unpacked** and pick the `extension` folder:
   `/usr/share/swiftget/extension` on Linux, `%LOCALAPPDATA%\SwiftGet\extension` on Windows.
4. Click the SwiftGet icon. It should say "Connected to the app."

After installing a newer SwiftGet, press the reload arrow on the plugin's card and reload open pages.

Downloads then go to SwiftGet, and videos get a **Download this video** button. To leave a site or
file type alone, open **Settings** in the app. Right-click a page for "Download all links".

Opera works the same way through `opera://extensions`. For Firefox, open `about:debugging`, choose **This Firefox >
Load Temporary Add-on**, and pick `manifest.json` in the `extension-firefox` folder next to `extension`. Firefox
forgets it when it closes: to keep it, the plugin must be signed by Mozilla (`target/swiftget-firefox.xpi` is
the file to send), or installed in Firefox Developer Edition with signature checks off.

## Using the desktop app

- **Download window:** opens for each download that starts, with its connections, its own speed limit,
  and what to do when it is done. Turn it off under **Settings > General**.
- **Speed and data limits:** **Settings > Speed**. The button at the top turns the speed limit on or off.
- **Proxy:** **Settings > Proxy**, HTTP or SOCKS5, with sign-in. HTTP proxies can also use NTLM or your
  computer account (Kerberos).
- **Sign-ins:** **Settings > Sign-ins** keeps names and passwords for company servers and FTP. They are encrypted
  with a key from the system keychain.
- **Virus check:** **Settings > Virus check** runs Microsoft Defender, ClamAV or your own program on finished files.
- **View:** list or table, columns, toolbar buttons and language are under **Settings > View**.
- **Copied links and updates:** both are off until set under **Settings > General**. The update check needs an `https`
  address that answers `{"version": "0.2.0", "url": "https://…"}`.
- **Scheduler:** queues that start and stop at set times, repeat, look for newer versions of files, and
  can turn off the computer. SwiftGet must be running at that time; the tray is enough.
- **Site grabber:** lists the files of a site, or saves a copy to read offline. It reads pages as the
  server sends them, so links that a page adds with scripts are not found.

DRM-protected video (Netflix, Prime Video and similar) cannot be downloaded.

## Android 10 or newer

1. Download the APK from [Releases](https://github.com/chaoszero6/swiftget/releases), or build one:
   - Release: `apps/mobile/build-apk.sh aarch64 release`, then `apps/mobile/sign-apk.sh <key folder> <new APK>`.
   - Test: `apps/mobile/build-apk.sh`. It is written to
     `apps/mobile/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk`.
2. Copy it to the phone, open it, and allow installing from that app when asked.
3. In any browser, share a link to SwiftGet to download it.
4. To send links to the computer, open **Phones** in the desktop app, then on the phone
   **Settings > Pair a computer**, and scan the code. Both must be on the same Wi-Fi. If Windows asks,
   allow SwiftGet on private networks.

## For developers

- `crates/engine`: downloads, queue, videos. `crates/bridge`: link between browser and app.
- `crates/share`: phone to computer.
- `crates/grabber`: site grabber.
- `apps/desktop`, `apps/mobile`: the apps. `apps/ui`: what they share. `extension`: the plugin.
- Tests: `cargo test`, `node --test extension/rules.test.mjs`, and `tests/e2e/run.sh <results folder>`
  after `docker/build-desktop.sh`. The images come from `docker/*.Dockerfile`.

## License

SwiftGet is under the [MIT License](LICENSE). The desktop installers also include yt-dlp, FFmpeg and Deno, which
keep their own licenses: see `NOTICE.txt` in the installed `tools` folder.
