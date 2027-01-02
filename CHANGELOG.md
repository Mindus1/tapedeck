# Changelog

## [0.6.2](https://github.com/ferrichrome/tapedeck/compare/v0.6.1...v0.6.2) (2027-01-02)


### Fixed

* the website is now at tapedeck.ferrichrome.org, and the app links there ([#118](https://github.com/ferrichrome/tapedeck/issues/118)) ([dcb4b0b](https://github.com/ferrichrome/tapedeck/commit/dcb4b0bb2bdfa0abe1f5b6e7b32bbfcad387ee2b))

## [0.6.1](https://github.com/ferrichrome/tapedeck/compare/v0.6.0...v0.6.1) (2027-01-01)


### Fixed

* Tapedeck's own extension catalog is read from where it moved, and keeps its key and your settings ([#113](https://github.com/ferrichrome/tapedeck/issues/113)) ([6cd7966](https://github.com/ferrichrome/tapedeck/commit/6cd7966bfc96946096affbefd76f550590d411bf))

## [0.6.0](https://github.com/ferrichrome/tapedeck/compare/v0.5.0...v0.6.0) (2027-01-01)


### Added

* a recording can be starred while it is still running ([#101](https://github.com/ferrichrome/tapedeck/issues/101)) ([ed268f3](https://github.com/ferrichrome/tapedeck/commit/ed268f3a92720518303f9d9ef2f2b26e91881301))
* a running recording can be shared, live now and as the finished video under the same link later ([#83](https://github.com/ferrichrome/tapedeck/issues/83)) ([44107ba](https://github.com/ferrichrome/tapedeck/commit/44107ba694722e39b2638c23b1ee0487ef21832d))
* a shared video plays with chapters, gaps, chat activity and theater mode, and a link's videos are listed on the left ([#82](https://github.com/ferrichrome/tapedeck/issues/82)) ([f243a52](https://github.com/ferrichrome/tapedeck/commit/f243a52832e26ada4dabb27f731470c0e7b29234))
* every clip and bookmark can be browsed on one page in the Library ([#93](https://github.com/ferrichrome/tapedeck/issues/93)) ([788ec3b](https://github.com/ferrichrome/tapedeck/commit/788ec3bc23992a08217df1ea9ba78c7e4f10f524))
* **extensions:** a catalog can be signed with a key that is also safe from quantum computers ([#81](https://github.com/ferrichrome/tapedeck/issues/81)) ([e3f4545](https://github.com/ferrichrome/tapedeck/commit/e3f4545a37a9f71ea440a49cb5742072e010ac48))
* **extensions:** a catalog can be up to 10 MB ([#79](https://github.com/ferrichrome/tapedeck/issues/79)) ([0ccdf8b](https://github.com/ferrichrome/tapedeck/commit/0ccdf8b75456a791240ba5ae40631efe9b794a29))
* **extensions:** a catalog whose signatures fit its key shows a green "Verified" ([#74](https://github.com/ferrichrome/tapedeck/issues/74)) ([71bba75](https://github.com/ferrichrome/tapedeck/commit/71bba757556806f86cf9e9cd8690c15788197a83))
* Now tells admins what to change while their Docker image still comes from its old address ([#111](https://github.com/ferrichrome/tapedeck/issues/111)) ([781d192](https://github.com/ferrichrome/tapedeck/commit/781d192fdb68a8ed3c6a50c1f23626733953d92f))
* **player:** a sleep timer pauses after 15, 30 or 60 minutes or at the end of the chapter ([#97](https://github.com/ferrichrome/tapedeck/issues/97)) ([efcea3d](https://github.com/ferrichrome/tapedeck/commit/efcea3d200fd21c6cd00d0b724b65ff10163802f))
* recording cards, service filters and the calendar show each service's icon ([#80](https://github.com/ferrichrome/tapedeck/issues/80)) ([f6d5b9c](https://github.com/ferrichrome/tapedeck/commit/f6d5b9c657c76094ea0dfa6348d3eee6f0855c66))
* see which recordings cleanup takes tonight and why, and keep one with a star ([#95](https://github.com/ferrichrome/tapedeck/issues/95)) ([20558c2](https://github.com/ferrichrome/tapedeck/commit/20558c2fcb53a45b454df8267435302595d98143))
* Tapedeck moved to github.com/ferrichrome/tapedeck, and so did its image and its website ([#110](https://github.com/ferrichrome/tapedeck/issues/110)) ([04de69f](https://github.com/ferrichrome/tapedeck/commit/04de69fece4a4414c8dbaaa4a39cab397e3ad9a8))
* the Library can be filtered by category, also with a click in the statistics ([#96](https://github.com/ferrichrome/tapedeck/issues/96)) ([8a04c55](https://github.com/ferrichrome/tapedeck/commit/8a04c55ba07d587a64c8fd821ec82f0a1c7831eb))
* the lock screen, a headset and media keys show and control what the player plays ([#94](https://github.com/ferrichrome/tapedeck/issues/94)) ([f804a0a](https://github.com/ferrichrome/tapedeck/commit/f804a0a860a77629f41123aec6c82ea82a9f038b))
* the settings and every share page link to Tapedeck's website ([#109](https://github.com/ferrichrome/tapedeck/issues/109)) ([8715a0d](https://github.com/ferrichrome/tapedeck/commit/8715a0d85dc969085e11ad6426f544a2adfee913))
* theme, language and the rest of Appearance are saved on the server and the same in every browser ([#102](https://github.com/ferrichrome/tapedeck/issues/102)) ([766e263](https://github.com/ferrichrome/tapedeck/commit/766e2630999425b56aceadb245ceb16b8f58c80d))


### Fixed

* a shared recording is kept as long as its link works ([#99](https://github.com/ferrichrome/tapedeck/issues/99)) ([41111fe](https://github.com/ferrichrome/tapedeck/commit/41111fe048d4027068d784a3605c651e4d118384))
* **player:** a key pressed right after the page opens is no longer lost ([#103](https://github.com/ferrichrome/tapedeck/issues/103)) ([7f55a92](https://github.com/ferrichrome/tapedeck/commit/7f55a9238754a9b9bd50fa342481d1fa7693e366))
* the checkbox for picking several recordings no longer sticks out on their cards ([#106](https://github.com/ferrichrome/tapedeck/issues/106)) ([fa19727](https://github.com/ferrichrome/tapedeck/commit/fa1972721105061c9a3426d54090cfb950fabbfe))
* the sidebar's list of services opens on top of the page, no longer behind the player ([#98](https://github.com/ferrichrome/tapedeck/issues/98)) ([f18b677](https://github.com/ferrichrome/tapedeck/commit/f18b677f1c8c576fccdb013cbf087bcb7c814b2a))
* the watch page no longer goes on far below its end when the chat has many badges ([#105](https://github.com/ferrichrome/tapedeck/issues/105)) ([137cb3b](https://github.com/ferrichrome/tapedeck/commit/137cb3bb6380a7e35605ac915d2db5b89a9fddfc))
* **ui:** a long key in the activity stays inside its box ([#78](https://github.com/ferrichrome/tapedeck/issues/78)) ([a372798](https://github.com/ferrichrome/tapedeck/commit/a3727984fd333c0e3d27c4a52e2b07f4ed86ba60))

## [0.5.0](https://github.com/ferrichrome/tapedeck/compare/v0.4.0...v0.5.0) (2026-12-30)


### Added

* **extensions:** Tapedeck brings the key of its own catalog, so that a changed one can't be trusted by mistake ([#66](https://github.com/ferrichrome/tapedeck/issues/66)) ([08f9482](https://github.com/ferrichrome/tapedeck/commit/08f94828a47d1a4cc4a9be7c5ceeac723ec44666))

## [0.4.0](https://github.com/ferrichrome/tapedeck/compare/v0.3.0...v0.4.0) (2026-12-30)


### Added

* **extensions:** catalogs can be signed, so that a changed catalog can't put its own program into Tapedeck ([#63](https://github.com/ferrichrome/tapedeck/issues/63)) ([580f413](https://github.com/ferrichrome/tapedeck/commit/580f41330a0313ef8477d0f570b9596240797cd1))
* share links have a page of their own, can be copied and changed, and show the chat and more beside the video ([#62](https://github.com/ferrichrome/tapedeck/issues/62)) ([5dd40e0](https://github.com/ferrichrome/tapedeck/commit/5dd40e0d662477e6cae74ece0b9b38603e58b1e6))


### Fixed

* a page opened without a login goes to the login page at once, without showing the app's frame first ([#61](https://github.com/ferrichrome/tapedeck/issues/61)) ([e5001ec](https://github.com/ferrichrome/tapedeck/commit/e5001ec33e2496d2c5ab62771a6a3d821e20c988))
* a restart no longer hides what was recorded before it, or puts its chat out of sync ([#53](https://github.com/ferrichrome/tapedeck/issues/53)) ([d3bf80e](https://github.com/ferrichrome/tapedeck/commit/d3bf80e177fb633cdadc209678f277b8e828728e))
* **extensions:** show the warning about automatic updates once, not below every extension ([#54](https://github.com/ferrichrome/tapedeck/issues/54)) ([e1ca687](https://github.com/ferrichrome/tapedeck/commit/e1ca687047c134bf431e92ace331c5d96c9e9919))
* resetting the Library's filters right after it opened no longer brings the search back ([#65](https://github.com/ferrichrome/tapedeck/issues/65)) ([bd829ec](https://github.com/ferrichrome/tapedeck/commit/bd829ec86cc25a6883d42f711c92d2a547a9e9a0))


### Dependencies

* bump streamlink from 8.6.3 to 8.7.0 in /docker in the tools group ([#58](https://github.com/ferrichrome/tapedeck/issues/58)) ([51998c5](https://github.com/ferrichrome/tapedeck/commit/51998c5eec569e6246cd2a7d5f4c8a3c531f4c52))

## [0.3.0](https://github.com/ferrichrome/tapedeck/compare/v0.2.0...v0.3.0) (2026-12-29)


### Added

* a warning when a stream is recorded into a folder whose drive is missing ([#34](https://github.com/ferrichrome/tapedeck/issues/34)) ([65df1e4](https://github.com/ferrichrome/tapedeck/commit/65df1e49772203e1e87a5d6059e775a0ef3f0751))
* an extension can bring its own icon ([#20](https://github.com/ferrichrome/tapedeck/issues/20)) ([cf00b39](https://github.com/ferrichrome/tapedeck/commit/cf00b39d194c7fc60e0e5c7d4185ceaee8cf3406))
* an extension can name the page of each of its channels ([#19](https://github.com/ferrichrome/tapedeck/issues/19)) ([c4fcc8b](https://github.com/ferrichrome/tapedeck/commit/c4fcc8b1e4f98c07e405c2c92c155290b2d39dbd))
* an update that changes the database keeps a copy from before, to go back with ([#31](https://github.com/ferrichrome/tapedeck/issues/31)) ([b1ee85c](https://github.com/ferrichrome/tapedeck/commit/b1ee85c12739019bf910d983298bf230f5b415c9))
* extensions can save the chat, too, and their channels can be simulcast twins ([#43](https://github.com/ferrichrome/tapedeck/issues/43)) ([06288bf](https://github.com/ferrichrome/tapedeck/commit/06288bf45312b96d9204d50be9602f8592a919b3))
* extensions changed by hand can be reloaded from Settings, without a restart ([#44](https://github.com/ferrichrome/tapedeck/issues/44)) ([5f48ff4](https://github.com/ferrichrome/tapedeck/commit/5f48ff4e01bc3670c52ba0cbe308bbb2e87fb4e0))
* extensions say when an update is there, and can update themselves if you want ([#38](https://github.com/ferrichrome/tapedeck/issues/38)) ([99aa975](https://github.com/ferrichrome/tapedeck/commit/99aa9759701324aed02a9bba13b848ba78a7988c))
* the chat can show only what people wrote, without the paid messages ([#49](https://github.com/ferrichrome/tapedeck/issues/49)) ([ff02b25](https://github.com/ferrichrome/tapedeck/commit/ff02b2543191a898ec6fb51ba3c08b374ee38e36))
* the settings backup has your channels with their schedules and rules, too ([#35](https://github.com/ferrichrome/tapedeck/issues/35)) ([6ae5c88](https://github.com/ferrichrome/tapedeck/commit/6ae5c8855b51ec08549272dfde2c8a5e012ad62a))


### Fixed

* a channel of an extension is no longer added twice under two spellings ([#18](https://github.com/ferrichrome/tapedeck/issues/18)) ([9d7ea49](https://github.com/ferrichrome/tapedeck/commit/9d7ea49e27c45eef409643ec83df6a060bb413e2))
* on Windows, an extension that uses Streamlink can record ([#45](https://github.com/ferrichrome/tapedeck/issues/45)) ([efff5b2](https://github.com/ferrichrome/tapedeck/commit/efff5b2b6eb1840340af49b68644045d92828f0a))
* Other sites come last in the list of services, after those from extensions ([#33](https://github.com/ferrichrome/tapedeck/issues/33)) ([7679393](https://github.com/ferrichrome/tapedeck/commit/76793934d412d7e8895133b6d813871195c927c0))
* safer recordings, and a round of security, speed, accessibility and usability fixes ([#24](https://github.com/ferrichrome/tapedeck/issues/24)) ([ee92ee5](https://github.com/ferrichrome/tapedeck/commit/ee92ee5ec535f006726cb10f000d6df3faab2b90))
* the keyboard's focus is kept after saving a form that was opened with the mouse ([#36](https://github.com/ferrichrome/tapedeck/issues/36)) ([58a0bdc](https://github.com/ferrichrome/tapedeck/commit/58a0bdc18a0e381174a7866b00bbed2a4daed0c0))


### Faster

* recording YouTube no longer holds up the database with every segment ([#37](https://github.com/ferrichrome/tapedeck/issues/37)) ([c7a55e9](https://github.com/ferrichrome/tapedeck/commit/c7a55e93bda0fdf077670c867d1414e32dc2efbf))
* recordings no longer start late because many Kick channels are being checked ([#39](https://github.com/ferrichrome/tapedeck/issues/39)) ([0fc5607](https://github.com/ferrichrome/tapedeck/commit/0fc5607c6efbe504a2c935ea8727f6dae5862eda))


### Dependencies

* bump corepack from 0.36.0 to 0.37.0 ([#15](https://github.com/ferrichrome/tapedeck/issues/15)) ([c456292](https://github.com/ferrichrome/tapedeck/commit/c456292d160b30473b23d7d50a572357abd8c787))
* bump pnpm from 9.6.0 to 12.30.1 ([#14](https://github.com/ferrichrome/tapedeck/issues/14)) ([6453ee5](https://github.com/ferrichrome/tapedeck/commit/6453ee565f756e4255ab52f6140392cb7c4e0b87))
* bump whisper.cpp from 1.9.5 to 1.9.6 ([#16](https://github.com/ferrichrome/tapedeck/issues/16)) ([7132420](https://github.com/ferrichrome/tapedeck/commit/7132420d6ff586ee117092b75c072896f8f9e2d5))

## 0.2.0 (2026-12-28)


### Added

* first public release ([9ce1a7f](https://github.com/ferrichrome/tapedeck/commit/9ce1a7f2a89898e23abdf950c623ad0b9d79c336))


### Dependencies

* bump node from `86e5f87` to `5f34ae8` ([#3](https://github.com/ferrichrome/tapedeck/issues/3)) ([b94a2af](https://github.com/ferrichrome/tapedeck/commit/b94a2af33aa67efe9f2c52f30b807282b28af26e))
* bump python from `ea99994` to `13776e2` ([#2](https://github.com/ferrichrome/tapedeck/issues/2)) ([ec365dc](https://github.com/ferrichrome/tapedeck/commit/ec365dc0465d2995f566c79d4d3969452f477e30))
* bump rust from `2f8c15e` to `1906bb6` ([#1](https://github.com/ferrichrome/tapedeck/issues/1)) ([d104b89](https://github.com/ferrichrome/tapedeck/commit/d104b8970fb0aa109bc456f59a356be7a738f433))
* bump the crates group across 1 directory with 2 updates ([#4](https://github.com/ferrichrome/tapedeck/issues/4)) ([08c1190](https://github.com/ferrichrome/tapedeck/commit/08c11904c313e8feb4013f3ae5b9b072d12d9fa0))
* bump yt-dlp from 2026.11.23 to 2026.12.12 in /docker in the tools group across 1 directory ([#5](https://github.com/ferrichrome/tapedeck/issues/5)) ([492f1c9](https://github.com/ferrichrome/tapedeck/commit/492f1c91ebedf4d819d241535ceafe323e8b814c))
