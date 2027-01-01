# Changelog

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
