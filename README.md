# 🎵 Mochy Web

**Mochy Web** is a browser-based version of [Mochy Desktop](https://github.com/ryukeicii/Mochy-Desktop), bringing its music listening experience to the web.

Built using the original Mochy desktop project's Rust backend and `mochy-core`, Mochy Web makes it possible to enjoy music through a browser on desktop, mobile, and other devices.

Make sure to join the [discord server](https://discord.gg/srGtg2DVCP)

> [!NOTE]
> Mochy Web is an independent web implementation of Mochy Desktop. It is not a separate official product and is not independently endorsed by the original Mochy developers.

## Self-Hosting Notice

Mochy Web is currently designed exclusively for self-hosting. You must provide your own VPS or server to run an instance. There are currently no plans to offer a publicly hosted version.»

## ✨ Features

- **Home Feed** – Browse the YouTube Music home feed.
- **Music Search** – Search for songs and discover music.
- **Albums & Artists** – Explore albums, artists, and their music.
- **Playlists** – Browse and play playlists.
- **Queue Management** – Manage your listening queue.
- **Radio & Autoplay** – Discover and automatically play related music.
- **Synced Lyrics** – View synchronized song lyrics.
- **Likes & Playlists** – Save liked songs and playlists locally in your browser.
- **Media Controls** – Support for browser and lock-screen media controls.
- **PWA Support** – Install Mochy Web as an app on supported devices.
- **Optional Authentication** – Protect your instance with password authentication.
- **Docker Support** – Deploy using Docker and Caddy with automatic HTTPS.

## 🛠️ Built With

- **Rust** – Backend implementation.
- **Axum** – HTTP server and API routing.
- **Tokio** – Asynchronous runtime.
- **Mochy Core** – Original Mochy music and lyrics functionality.
- **HTML, CSS & JavaScript** – Browser-based user interface.
- **Docker & Caddy** – Deployment and HTTPS support.

## 🚀 Installation

### Requirements

- Rust (stable toolchain)
- Cargo
- Internet connection

### Run Locally

Clone the repository:

```bash
git clone https://github.com/Luxivity/mochy-web.git
cd mochy-web
```

Navigate to the web directory:

```bash
cd web
```

Run the application:

```bash
cargo run --release
```

Open your browser and visit:

```text
http://localhost:8080
```

## 🌐 Self-Hosting

Mochy Web can be deployed on your own server using Docker.

### Requirements

- A VPS or server
- Docker and Docker Compose
- A domain name (recommended)

### Deploy with Docker

From the repository root:

```bash
MOCHY_DOMAIN=music.example.com \
MOCHY_PASSWORD=your-secure-password \
docker compose -f web/docker-compose.yml up -d --build
```

Replace `music.example.com` with your domain and choose a secure password.

Caddy automatically handles HTTPS certificate provisioning.

### Environment Variables

| Variable | Default | Description |
|---|---|---|
| `PORT` | `8080` | Server listening port |
| `HOST` | `0.0.0.0` | Server host |
| `MOCHY_PASSWORD` | Empty | Enables password authentication |
| `MOCHY_USER` | `mochy` | Authentication username |
| `MOCHY_STATIC` | `static` | Browser static files directory |

**Security note:** If you expose your instance publicly, configure a strong password.

## 🔄 Auto-Update

When Mochy Web is opened, the server checks the latest [GitHub release](https://github.com/Luxivity/mochy-web/releases). If it is newer than the running version, the page asks the visitor to update. On **Update now** the server downloads the release file, replaces its own program with it (the old one is deleted), restarts, and the page reloads on the new version.

To publish an update:

1. Set `version` in `web/Cargo.toml` to the new number (for example `0.2.0`) and build.
2. Create a GitHub release tagged `v0.2.0` and attach the build: on Windows `Mochy.exe` (any `.exe` or `.zip` works), on Linux `mochy-web-linux-x64` or `mochy-web-linux-arm64` (the file name must contain `linux-x64` or `linux-arm64`).

If `version` isn't raised to match the release, the new build still thinks it is old and keeps asking. Set `MOCHY_PASSWORD` on a public instance, otherwise any visitor can start an update. In Docker the update lasts until the container is recreated, so redeploy for a permanent one.

## 📱 Browser Compatibility

Mochy Web is designed to work across modern desktop and mobile browsers.

PWA installation and lock-screen media controls depend on browser and operating system support.

## 🙏 Credits & Acknowledgements

Mochy Web would not be possible without the original Mochy project and the work of its developers.

All credit for the original Mochy applications, their core functionality, and their respective contributions belongs to their original authors.

**Original projects:**

### Mochy Desktop

Original desktop application and Rust core implementation.

- Repository: https://github.com/ryukeicii/Mochy-Desktop
- Developer: [@ryukeicii](https://github.com/ryukeicii)

### Mochy Mobile / Android

Original Mochy mobile music application.

- Repository: https://github.com/realidkroo/mochy-music
- Developer: [@realidkroo](https://github.com/realidkroo)

### Official Mochy Website

https://mochy.fun/

**Special thanks** to the original Mochy developers and contributors for creating the project that made this web implementation possible.

## 📜 License

This web implementation uses the original Mochy project's `mochy-core` library.

The Mochy Desktop repository includes a GNU General Public License v3.0 (`GPL-3.0`) license.

Please refer to the original repository's license and preserve all applicable copyright notices and licensing requirements when redistributing this project or derivative works.

- [Original Mochy Desktop License](https://github.com/ryukeicii/Mochy-Desktop/blob/main/LICENSE)
- [Original Mochy Desktop Repository](https://github.com/ryukeicii/Mochy-Desktop)

## ❤️ Disclaimer

Mochy Web is intended to make the Mochy experience accessible through a web browser.

It is not an official release of Mochy Desktop or Mochy Mobile. All original trademarks, branding, and intellectual property remain with their respective owners.

---

**Mochy Web** – Your Mochy music experience, right in your browser. 🎧
