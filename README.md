# Netfiles RS

Netfiles (network file manager for LG webOS TVs) with the backend rewritten in Rust,
targeting **webOS 4.x (firmware 5.40.97)**. The UI is the original HTML/JS app
(hamedafra/netfiles-webos, MIT) with compatibility fixes; the network service is a
static ARMv7 Rust binary started by a tiny JS launcher (webOS can only launch JS services).

## Build
Push to GitHub: the **Build IPK** workflow cross-compiles `server/` (target
`armv7-unknown-linux-musleabi`, fully static) and packages `com.netfiles.rust_0.4.0_all.ipk`.
Install with `ares-install` or webOS Dev Manager.

## Supported in this version
SMB (2.0.2 - 3.0.2, NTLMv2, signing, share list, guest login, read/write), FTP, WebDAV, Nextcloud/ownCloud, S3 (SigV4): browse, stream with seeking, copy/move
between servers, rename, delete, new folder/file, search, Wake-on-LAN, external subtitles
(SRT/VTT/ASS, Windows-1256), photos, video/audio via the TV player.

## Not ported yet (hidden in the UI)
SFTP, FTPS, DLNA, Google Drive, OneDrive, Dropbox, MEGA, DTS->AC3 conversion,
in-file (MKV/MP4) subtitles, SMB 3.1.1-only/encrypted servers, computer names in discovery. Self-signed HTTPS certificates are not accepted.
Add a protocol by implementing `Backend` (server/src/backend.rs) and registering it in
`server/src/backends/mod.rs`.

## Layout
`app/` UI, `service/` launcher, `server/` Rust backend, `tools/build.js` packaging.
