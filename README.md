# AIOStreams renderer

Shows a web app without a browser. Its scripts run in V8, or the system's JavaScriptCore on iOS and tvOS, against a DOM written for this, its CSS and layout go through [Blitz](https://github.com/DioxusLabs/blitz), which is made of Servo's Stylo, Taffy and Parley, and OpenGL ES 2 or 3 draws the result, through ANGLE on iOS and tvOS.

It is made for the apps of [AIOStreams](https://github.com/Viren070/AIOStreams): on Android, where the system's WebView would otherwise show its web app, on iPhone, iPad and Apple TV, and on Samsung (Tizen) and LG (webOS) TVs. Cheap TVs have slow processors and little memory, and a browser engine spends much of both on things this one app never uses. It isn't a general browser: it runs one page, from files the app ships, and has the parts of the web platform that page needs.

- [In an Android app](#in-an-android-app)
- [In an iOS or tvOS app](#in-an-ios-or-tvos-app)
- [On Samsung and LG TVs](#on-samsung-and-lg-tvs)
- [What a page can use](#what-a-page-can-use)
- [How it works](#how-it-works)
- [Building](#building)
- [Releases](#releases)
- [Licence](#licence)

## In an Android app

`RendererView` is a view like any other. It needs Android 7.

```kotlin
val view = RendererView(context)
view.start(
    WebPage(
        folder = "web", // assets/web/index.html and what it loads
        address = "https://app.example/index.html",
        userAgent = "Example/1.0",
        port = "appPort",
        startScript = "window.isTv = true",
    ),
    object : RendererView.Listener {
        override fun onMessage(message: String) = handle(message)
        override fun onLink(url: String) = open(url)
        override fun onFailed(reason: String) = showWebViewInstead()
        override fun onPickFiles(multiple: Boolean) = pickFiles(multiple) // then view.picked(files)
    },
)
```

The page and the app talk as they would through a WebView's message listener: the page calls `window.appPort.postMessage(text)` and sets `window.appPort.onmessage`, the app calls `view.send(text)` and hears `onMessage`. `startScript` runs before the page's own scripts.

The page is drawn over the window, and whatever it leaves clear shows the window beneath, such as a video. `view.cut` leaves a hole in a page that isn't clear there.

Keys from a remote or a keyboard go to the page, apart from Back, volume and the media keys, and touch, a mouse and its wheel go to it as pointer events. Text fields open the system's keyboard.

## In an iOS or tvOS app

`Renderer.xcframework` has a `RendererView` for iOS and tvOS 17.4 and later.

```swift
import Renderer

let view = RendererView()
view.listener = self // a RendererViewListener
view.isSeeThrough = true
view.startFolder(
    web.path, // the folder with index.html and what it loads
    address: "https://app.example/index.html",
    port: "appPort",
    startScript: "window.isTv = true")

func rendererDidReceiveMessage(_ message: String) { handle(message) }
func rendererDidOpenLink(_ link: String) { open(link) }
func rendererDidFail(_ reason: String) { show(reason) }
```

Messages and `view.cut` work as on Android, and `isSeeThrough` shows what is beneath the view wherever the page leaves it clear. The view controller passes presses on with `view.take(press, isDown:)`, which answers whether the page takes them. On tvOS, swipes on the remote reach the page as arrow keys.

An iPhone shows more than 60 frames a second only where the app's `Info.plist` sets `CADisableMinimumFrameDurationOnPhone`.

`RendererView.log(toFolder:)` keeps a log there, and returns a report of the last run if it crashed. `isInspectable` lets Safari's Web Inspector reach the page's scripts.

## On Samsung and LG TVs

Both are 32-bit ARM with an old glibc, so their builds target `targets/armv7-tv-linux-gnueabi.json`: soft-float calls, glibc 2.17 and emulated thread-locals.

On Samsung TVs, `crates/tizen` builds `librenderer.so` and `tizen/` is the .NET library an app hosts it with, as the TVs take no package of native code alone. `Renderer.Open` shows the page in a window of its own over the whole screen, with the remote's keys, and passes messages as on Android. TVs that refuse to load a library from an app's own files get it through a loader in `tizen/Elf.cs`.

On LG TVs, `crates/webos` builds `renderer`, a program an app's `appinfo.json` names as its `main`. It shows `web/index.html` from beside it with SDL-webOS, and gives the page's start script the TV's service bus, the window media plays in and an address on 127.0.0.1 for `data:` ones, by the messages `src/main.rs` lists.

## What a page can use

Most of what a React app built for current browsers calls: the DOM with events, focus, selectors and mutation, pointer events, resize and intersection observers, `fetch`, WebSockets, `localStorage`, a simple IndexedDB, streams, hash routing, timers, animations, `element.animate`, view transitions, `FontFace`, pictures, inline SVG, a 2D canvas for reading and writing pixels, and file inputs on Android and iOS. CSS is as complete as Blitz has it, with `:has()`, `anchor()`, container queries by size and style, and animations on `scroll()` timelines.

Where it is built with libass, as it is for iOS, tvOS and the TVs, and for Android with `--libass`, a canvas's `libass` context draws ASS subtitles over a video the app plays.

What it lacks:

- Blend modes, conic gradients, and filters other than blurs, shadows and those that change how strong colours are
- Opacity for a group as a whole: each thing in it is see-through by itself, so what lies under another shows through
- Workers, modules, WebAssembly, frames, and audio or video elements
- Shadow roots, text selection outside fields, and accessibility

`console` messages and errors go to the log.

## How it works

One thread runs the page. It takes messages, runs due tasks for a few milliseconds at a time, and makes a frame when the page has asked for one or changed something: animation callbacks, then styles and layout, then a recording of what to draw. Every piece of the page's code runs in a call of its own, between which the engine runs its promises. Requests, sockets, saved data and picture decoding have threads of their own and post their answers to the page's.

Another thread draws the last recording, and draws it again for every refresh of the screen while something in it moves. Where elements go, how they turn and how they fade, by style sheets or `element.animate`, is worked out ahead and recorded with them, so a page that is busy doesn't hold them up. Whatever else is animated, such as a colour, has the page make every frame.

That thread scrolls too, where a finger does it. The app's touches go right to it, and it moves what they scroll and flings it on, at every refresh, however busy the page is. The page says what a finger scrolls once it has moved far enough, and then catches up at each frame it makes, with a `scroll` event. For there to be something to show, it paints more of what scrolls than is in view, further ahead the faster that goes. What stays in the window, sticks or goes along with a `scroll()` timeline is recorded as such, so it does so between the page's frames as well. A page that is busy for longer than that lasts leaves the rest clear until it has painted more. Without a touch screen, as on TVs, nothing is painted ahead.

The page's tree is kept twice. `dom/` has the nodes scripts see, and each node in the document has a copy, by number, that Blitz lays out. Changes go straight to the copy. Reading a size brings the layout up to date and answers through a shared array of numbers, as making an object for each answer would cost more than the answer.

Pictures never enter JavaScript. The page has their names and sizes, and one is decoded when it is first drawn, at the size it is drawn at.

Everything becomes quads in a few draw calls, with rounded corners, borders, shadows, clips and fading edges computed in the shader. What covers much of the screen gets a program with only what it needs. Slow TVs have the least bandwidth for offscreen buffers, so few things use them: what shows through an element with a `backdrop-filter`, masks that are more than a gradient, content that turns or fades as one, and a picture whose new blur is still being decoded. They are drawn before the screen is, and kept for as long as nothing in them changes.

Subtitles are rendered by libass on a thread of their own, ahead of the video's clock, and drawn from an atlas of their glyphs' masks, or blended into a texture by the processor.

| Folder | What it holds |
| --- | --- |
| `dom/` | The DOM and window, in TypeScript |
| `crates/browser` | The page's thread, and what its scripts can ask for natively |
| `crates/document` | The page as Blitz sees it: edits, selectors, styles and positions |
| `crates/paint` | Drawing with OpenGL ES, and the textures for glyphs, gradients, pictures and subtitles |
| `crates/script` | The interface to the JavaScript engine |
| `crates/ass`, `crates/subtitles` | libass, and the subtitles it renders ahead of a video |
| `crates/egl` | The EGL screen of the Android and Samsung libraries |
| `crates/android`, `android/` | The Android library, in Rust and Kotlin |
| `crates/apple`, `apple/` | A view for iOS and tvOS, in Rust and Objective-C |
| `crates/tizen`, `tizen/` | The Samsung library, in Rust, and its .NET side |
| `crates/webos` | The LG program |
| `crates/emutls` | Emulated thread-locals for the TVs' glibc |
| `targets/` | The TVs' target |
| `v8/` | V8's version, its build and `script.h` for it |
| `jsc/` | `script.h` for the JavaScriptCore of iOS and tvOS |
| `patches/` | Changes to Blitz, AnyRender, Stylo, zune-core and zune-jpeg that aren't in them yet |

## Building

It takes [Rust](https://rustup.rs) with the Android targets, Node 22 or later, the Android SDK with platform 37.2 and an NDK, and JDK 17 or later.

```sh
rustup target add aarch64-linux-android thumbv7neon-linux-androideabi x86_64-linux-android
npm install --prefix dom
node scripts/sources.mjs      # fetches Blitz, AnyRender, Stylo, zune-core and zune-jpeg and applies the patches
node scripts/android.mjs      # the native libraries, for all processors or those it is given
cd android && ./gradlew assembleRelease
```

`scripts/android.mjs` needs V8 in `v8/prebuilt`, unpacked from the release named after `v8/version.txt`:

```sh
gh release download "v8-$(cat v8/version.txt)" -p libscript-android.tar.gz -O - | tar -xz -C v8/prebuilt
```

`v8/build.sh` builds it instead, on Linux, with about 12 GB of disk and an hour or more for each processor.

With `--inspect`, the app evaluates any script sent to port 21480 on the device and answers with the result. Such a build is never for release.

```sh
adb forward tcp:21480 tcp:21480
printf 'document.activeElement.outerHTML\0' | nc localhost 21480
```

The TVs' builds take Linux, Rust nightly with `rust-src`, and [zig](https://ziglang.org) as their C compiler. They need V8 for `linux-arm` in `v8/prebuilt/linux-arm`, from `libscript-linux-arm.tar.gz` in the same release as Android's, and libass from the `linux-softfp` platform of [AIOStreams/libs](https://github.com/AIOStreams/libs), in the release `libs/version.txt` names, unpacked into `libs/prebuilt/linux-arm`. The LG program links against stubs of SDL2 that `tv.sh` makes, and runs with the TV's own.

```sh
mkdir -p v8/prebuilt libs/prebuilt
gh release download "v8-$(cat v8/version.txt)" -p libscript-linux-arm.tar.gz -O - | tar -xz -C v8/prebuilt
gh release download "$(cat libs/version.txt)" -R AIOStreams/libs -p libs-linux-softfp-armv7l.zip
unzip libs-linux-softfp-armv7l.zip -d libs/prebuilt/linux-arm
scripts/tv.sh tizen      # target/armv7-tv-linux-gnueabi/release/librenderer.so
scripts/tv.sh webos      # .../release/renderer
```

The iOS and tvOS build takes a Mac with Xcode, and Rust nightly with `rust-src` and the iOS targets. It needs ANGLE and libass from the `ios` and `tvos` platforms of AIOStreams/libs, in the same release, unpacked into `libs/prebuilt/ios` and `libs/prebuilt/tvos`.

```sh
rustup +nightly target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
for system in ios tvos; do
  gh release download "$(cat libs/version.txt)" -R AIOStreams/libs -p "libs-$system.zip"
  unzip "libs-$system.zip" -d "libs/prebuilt/$system"
done
scripts/apple.sh         # target/apple/Renderer.xcframework
```

## Releases

A tag `v*` builds `renderer.aar`, `renderer-tizen.tar.gz` with `librenderer.so` and `libscript.so`, `renderer-webos.tar.gz` with `renderer` and `libscript.so`, and `renderer-apple.zip` with `Renderer.xcframework`, and publishes them with a `SHA256SUMS`. Each carries the licences of what it holds, in the apps' list shape: `renderer-licenses.json` in the AAR's assets, `licenses.json` in each tarball and in the zip. They come from `about.toml` for the crates, `scripts/licenses.mjs`, and the V8 release's lists. For a new V8, change `v8/version.txt`, run the V8 workflow for Android's processors and for `linux-arm`, which publishes `v8-<version>` with each one's licence list, and put the hashes of the libraries and lists in `v8/SHA256SUMS`. A new release of AIOStreams/libs goes in `libs/version.txt`, with its packages' hashes in `libs/SHA256SUMS`.

## Licence

AGPL-3.0-only. The library contains Blitz and AnyRender (MIT or Apache-2.0) and Stylo (MPL-2.0), V8 (BSD-3-Clause) on Android and TVs, libass (ISC) on TVs, iOS and tvOS, and ANGLE (BSD-3-Clause) on iOS and tvOS, among others.
