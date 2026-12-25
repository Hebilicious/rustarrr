# rustarrr

## 0.3.0 (2026-12-25)

### Features

- implement stream.find and title.find streamable support ([#32](https://github.com/Hebilicious/rustarrr/pull/32), [`b95e1c6`](https://github.com/Hebilicious/rustarrr/commit/b95e1c6a0fc6e22e28e9beeb123a681b643153eb))
- adopt schematic config, autonomous daemon loops, and pack import ([#28](https://github.com/Hebilicious/rustarrr/pull/28), [`fbc33c2`](https://github.com/Hebilicious/rustarrr/commit/fbc33c2712af4a4dd8f2a266b23d4f8047cba023))
- verify qBittorrent .torrent and magnet payloads before download ([#27](https://github.com/Hebilicious/rustarrr/pull/27), [`596c984`](https://github.com/Hebilicious/rustarrr/commit/596c984f8e87bcc0c112ed4e1f5454e17f69636a))
- add batch pack import and Jellyfin provider-ID naming ([#26](https://github.com/Hebilicious/rustarrr/pull/26), [`c39cd36`](https://github.com/Hebilicious/rustarrr/commit/c39cd36911eaa851984f999259f0782f1e8abc47))
- parse 4K/UHD, preserve movie BR-DISK resolution, and separate audio vs subtitle languages ([#25](https://github.com/Hebilicious/rustarrr/pull/25), [`a1e4a36`](https://github.com/Hebilicious/rustarrr/commit/a1e4a36c927811d23d99ecb66fa80e9fbab0c92d))
- add pre-download payload verification and AniList-first anime metadata ([#23](https://github.com/Hebilicious/rustarrr/pull/23), [`a55b504`](https://github.com/Hebilicious/rustarrr/commit/a55b504a8ad47e19b864ebd9ad75016e385dad0b))
- add dialect-free Rego scoring, honest parsing, and multi-season packs ([#22](https://github.com/Hebilicious/rustarrr/pull/22), [`093928c`](https://github.com/Hebilicious/rustarrr/commit/093928c6aee2a093e0b94c9c4dcef5c44003c4cb))
- add live verification harness and fix nine live-stack bugs ([#21](https://github.com/Hebilicious/rustarrr/pull/21), [`5376046`](https://github.com/Hebilicious/rustarrr/commit/5376046f38d1a6aff9dfa851b018da01b1f338af))
- wire SurrealDB store, LIVE SELECT bus, and Wave 2-4 engines ([#20](https://github.com/Hebilicious/rustarrr/pull/20), [`c300fd5`](https://github.com/Hebilicious/rustarrr/commit/c300fd599504cd27011138f16d087c396344f0af))
- add subtitle providers, script/encoding guard, audio/cue sync, and LLM translation fallback ([#17](https://github.com/Hebilicious/rustarrr/pull/17), [`46f8e24`](https://github.com/Hebilicious/rustarrr/commit/46f8e24a9d6656770a9821d7a7fb66bb235831b9))
- crash-safe mediaprobe + crc-turbo importer, Jellyfin sync, and 4-place delete ([#14](https://github.com/Hebilicious/rustarrr/pull/14), [`d559d5d`](https://github.com/Hebilicious/rustarrr/commit/d559d5d5ec140118ab9541259d665aa4fa284a22))
- add multi-arch container workflow and shadow deployment template ([#15](https://github.com/Hebilicious/rustarrr/pull/15), [`1ecf1f5`](https://github.com/Hebilicious/rustarrr/commit/1ecf1f5817432d589a32e13b5b82d92e3157c614))
- add live app state importer and shadow mode engine ([#13](https://github.com/Hebilicious/rustarrr/pull/13), [`312fe80`](https://github.com/Hebilicious/rustarrr/commit/312fe80b2f9154102e460387d2f79d17e5f03e58))
- implement Real-Debrid, built-in librqbit + plays cache, and qBittorrent ([#12](https://github.com/Hebilicious/rustarrr/pull/12), [`821ab95`](https://github.com/Hebilicious/rustarrr/commit/821ab95803e45f6ff542f787b8cfd55d4c913cbc))
- add configurable metadata providers, anime mappings, and aired-count guard ([#11](https://github.com/Hebilicious/rustarrr/pull/11), [`30baf0d`](https://github.com/Hebilicious/rustarrr/commit/30baf0dfe8ede21c5ea78574759743b1f7c06ec4))
- implement regorus scoring, CF compiler, and R7c plays-cache policy ([#9](https://github.com/Hebilicious/rustarrr/pull/9), [`406d6c7`](https://github.com/Hebilicious/rustarrr/commit/406d6c7fa30f7d828906ac800cb650322bd20e1f))
- implement SurrealDB 4.1 schema, graph queries, and LIVE SELECT bridge ([#8](https://github.com/Hebilicious/rustarrr/pull/8), [`4681e23`](https://github.com/Hebilicious/rustarrr/commit/4681e23ead8548f2ede3c8c3acc4350e5234129d))
- add Torznab and runtime Cardigann v12 indexer engine ([#7](https://github.com/Hebilicious/rustarrr/pull/7), [`ee4f9c4`](https://github.com/Hebilicious/rustarrr/commit/ee4f9c41e21255b99b5a6a9c4189db00b4cf5840))
- implement clean-room release parser with 100% non-buggy oracle parity ([#6](https://github.com/Hebilicious/rustarrr/pull/6), [`ece4c65`](https://github.com/Hebilicious/rustarrr/commit/ece4c6506ae12516a726c4dcbc6df3e0a1eb35e5))
- build AcidCat 0.35 catalog and multi-surface skeleton ([#5](https://github.com/Hebilicious/rustarrr/pull/5), [`e9c8f01`](https://github.com/Hebilicious/rustarrr/commit/e9c8f018581101f37093908f58c6675058cd27b2))
- add live oracle collector, anonymized fixtures, and offline parity harness ([#4](https://github.com/Hebilicious/rustarrr/pull/4), [`63559a6`](https://github.com/Hebilicious/rustarrr/commit/63559a680fd7ce3dbfd705d3773176112bdd6885))
- scaffold Cargo/moon workspace, domain types & DTO traits ([#2](https://github.com/Hebilicious/rustarrr/pull/2), [`1c6a82c`](https://github.com/Hebilicious/rustarrr/commit/1c6a82c4c9e20316871812c7b5357be1a25bb002))

### Improvements

- skip applied DDL migrations and hydrate indexers concurrently ([#31](https://github.com/Hebilicious/rustarrr/pull/31), [`873e8f5`](https://github.com/Hebilicious/rustarrr/commit/873e8f5637483babef61129c8e05efb16bac9cbc))
- optimize SurrealDB 4.1.2 / SurrealKV for ARM64 Pi 5 ([#19](https://github.com/Hebilicious/rustarrr/pull/19), [`83897a0`](https://github.com/Hebilicious/rustarrr/commit/83897a075c51b43dde2b68d1aba4aa021b7f9142))
- benchmark SurrealDB 4.1 embedded vs server on ARM64 Pi 5 ([#10](https://github.com/Hebilicious/rustarrr/pull/10), [`5d2488d`](https://github.com/Hebilicious/rustarrr/commit/5d2488d6de8eb4e73cfa1619012fbb2a42b49a8f))

## 0.2.0 (2026-12-25)

### Features

- implement stream.find and title.find streamable support ([#32](https://github.com/Hebilicious/rustarrr/pull/32), [`b95e1c6`](https://github.com/Hebilicious/rustarrr/commit/b95e1c6a0fc6e22e28e9beeb123a681b643153eb))
- adopt schematic config, autonomous daemon loops, and pack import ([#28](https://github.com/Hebilicious/rustarrr/pull/28), [`fbc33c2`](https://github.com/Hebilicious/rustarrr/commit/fbc33c2712af4a4dd8f2a266b23d4f8047cba023))
- verify qBittorrent .torrent and magnet payloads before download ([#27](https://github.com/Hebilicious/rustarrr/pull/27), [`596c984`](https://github.com/Hebilicious/rustarrr/commit/596c984f8e87bcc0c112ed4e1f5454e17f69636a))
- add batch pack import and Jellyfin provider-ID naming ([#26](https://github.com/Hebilicious/rustarrr/pull/26), [`c39cd36`](https://github.com/Hebilicious/rustarrr/commit/c39cd36911eaa851984f999259f0782f1e8abc47))
- parse 4K/UHD, preserve movie BR-DISK resolution, and separate audio vs subtitle languages ([#25](https://github.com/Hebilicious/rustarrr/pull/25), [`a1e4a36`](https://github.com/Hebilicious/rustarrr/commit/a1e4a36c927811d23d99ecb66fa80e9fbab0c92d))
- add pre-download payload verification and AniList-first anime metadata ([#23](https://github.com/Hebilicious/rustarrr/pull/23), [`a55b504`](https://github.com/Hebilicious/rustarrr/commit/a55b504a8ad47e19b864ebd9ad75016e385dad0b))
- add dialect-free Rego scoring, honest parsing, and multi-season packs ([#22](https://github.com/Hebilicious/rustarrr/pull/22), [`093928c`](https://github.com/Hebilicious/rustarrr/commit/093928c6aee2a093e0b94c9c4dcef5c44003c4cb))
- add live verification harness and fix nine live-stack bugs ([#21](https://github.com/Hebilicious/rustarrr/pull/21), [`5376046`](https://github.com/Hebilicious/rustarrr/commit/5376046f38d1a6aff9dfa851b018da01b1f338af))
- wire SurrealDB store, LIVE SELECT bus, and Wave 2-4 engines ([#20](https://github.com/Hebilicious/rustarrr/pull/20), [`c300fd5`](https://github.com/Hebilicious/rustarrr/commit/c300fd599504cd27011138f16d087c396344f0af))
- add subtitle providers, script/encoding guard, audio/cue sync, and LLM translation fallback ([#17](https://github.com/Hebilicious/rustarrr/pull/17), [`46f8e24`](https://github.com/Hebilicious/rustarrr/commit/46f8e24a9d6656770a9821d7a7fb66bb235831b9))
- crash-safe mediaprobe + crc-turbo importer, Jellyfin sync, and 4-place delete ([#14](https://github.com/Hebilicious/rustarrr/pull/14), [`d559d5d`](https://github.com/Hebilicious/rustarrr/commit/d559d5d5ec140118ab9541259d665aa4fa284a22))
- add multi-arch container workflow and shadow deployment template ([#15](https://github.com/Hebilicious/rustarrr/pull/15), [`1ecf1f5`](https://github.com/Hebilicious/rustarrr/commit/1ecf1f5817432d589a32e13b5b82d92e3157c614))
- add live app state importer and shadow mode engine ([#13](https://github.com/Hebilicious/rustarrr/pull/13), [`312fe80`](https://github.com/Hebilicious/rustarrr/commit/312fe80b2f9154102e460387d2f79d17e5f03e58))
- implement Real-Debrid, built-in librqbit + plays cache, and qBittorrent ([#12](https://github.com/Hebilicious/rustarrr/pull/12), [`821ab95`](https://github.com/Hebilicious/rustarrr/commit/821ab95803e45f6ff542f787b8cfd55d4c913cbc))
- add configurable metadata providers, anime mappings, and aired-count guard ([#11](https://github.com/Hebilicious/rustarrr/pull/11), [`30baf0d`](https://github.com/Hebilicious/rustarrr/commit/30baf0dfe8ede21c5ea78574759743b1f7c06ec4))
- implement regorus scoring, CF compiler, and R7c plays-cache policy ([#9](https://github.com/Hebilicious/rustarrr/pull/9), [`406d6c7`](https://github.com/Hebilicious/rustarrr/commit/406d6c7fa30f7d828906ac800cb650322bd20e1f))
- implement SurrealDB 4.1 schema, graph queries, and LIVE SELECT bridge ([#8](https://github.com/Hebilicious/rustarrr/pull/8), [`4681e23`](https://github.com/Hebilicious/rustarrr/commit/4681e23ead8548f2ede3c8c3acc4350e5234129d))
- add Torznab and runtime Cardigann v12 indexer engine ([#7](https://github.com/Hebilicious/rustarrr/pull/7), [`ee4f9c4`](https://github.com/Hebilicious/rustarrr/commit/ee4f9c41e21255b99b5a6a9c4189db00b4cf5840))
- implement clean-room release parser with 100% non-buggy oracle parity ([#6](https://github.com/Hebilicious/rustarrr/pull/6), [`ece4c65`](https://github.com/Hebilicious/rustarrr/commit/ece4c6506ae12516a726c4dcbc6df3e0a1eb35e5))
- build AcidCat 0.35 catalog and multi-surface skeleton ([#5](https://github.com/Hebilicious/rustarrr/pull/5), [`e9c8f01`](https://github.com/Hebilicious/rustarrr/commit/e9c8f018581101f37093908f58c6675058cd27b2))
- add live oracle collector, anonymized fixtures, and offline parity harness ([#4](https://github.com/Hebilicious/rustarrr/pull/4), [`63559a6`](https://github.com/Hebilicious/rustarrr/commit/63559a680fd7ce3dbfd705d3773176112bdd6885))
- scaffold Cargo/moon workspace, domain types & DTO traits ([#2](https://github.com/Hebilicious/rustarrr/pull/2), [`1c6a82c`](https://github.com/Hebilicious/rustarrr/commit/1c6a82c4c9e20316871812c7b5357be1a25bb002))

### Improvements

- skip applied DDL migrations and hydrate indexers concurrently ([#31](https://github.com/Hebilicious/rustarrr/pull/31), [`873e8f5`](https://github.com/Hebilicious/rustarrr/commit/873e8f5637483babef61129c8e05efb16bac9cbc))
- optimize SurrealDB 4.1.2 / SurrealKV for ARM64 Pi 5 ([#19](https://github.com/Hebilicious/rustarrr/pull/19), [`83897a0`](https://github.com/Hebilicious/rustarrr/commit/83897a075c51b43dde2b68d1aba4aa021b7f9142))
- benchmark SurrealDB 4.1 embedded vs server on ARM64 Pi 5 ([#10](https://github.com/Hebilicious/rustarrr/pull/10), [`5d2488d`](https://github.com/Hebilicious/rustarrr/commit/5d2488d6de8eb4e73cfa1619012fbb2a42b49a8f))
