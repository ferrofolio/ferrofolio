# Changelog

## [0.3.0](https://github.com/ferrofolio/ferrofolio/compare/v0.2.0...v0.3.0) (2026-12-25)


### ⚠ BREAKING CHANGES

* say when the consent at a bank may still be valid after disconnecting ([#60](https://github.com/ferrofolio/ferrofolio/issues/60))
* turn reserves into savings goals across accounts ([#53](https://github.com/ferrofolio/ferrofolio/issues/53))

### Features

* require strong passwords and support password managers at sign-up ([#51](https://github.com/ferrofolio/ferrofolio/issues/51)) ([427fecc](https://github.com/ferrofolio/ferrofolio/commit/427fecca8d746131bc467d725af3004dd02c7271f4865144545b08e6cbf36b16))
* say when the consent at a bank may still be valid after disconnecting ([#60](https://github.com/ferrofolio/ferrofolio/issues/60)) ([2475366](https://github.com/ferrofolio/ferrofolio/commit/24753664fe8a92bdeca94a59b6b42bfb3aa3f61a2d95e283beccd4fdf8d832e6))
* show several depots together or one by one ([#58](https://github.com/ferrofolio/ferrofolio/issues/58)) ([a66a4e9](https://github.com/ferrofolio/ferrofolio/commit/a66a4e9b1e263329e9806d7e94deb7441d76666e0cd750d70745a9f77b09ced3))
* show the whole history of every account in the charts ([#49](https://github.com/ferrofolio/ferrofolio/issues/49)) ([f0c7855](https://github.com/ferrofolio/ferrofolio/commit/f0c78557cc212a4d3c87a1b56f0ca1ab92a27f3288f100e64f7b4fe9be831090))
* turn reserves into savings goals across accounts ([#53](https://github.com/ferrofolio/ferrofolio/issues/53)) ([ba90627](https://github.com/ferrofolio/ferrofolio/commit/ba90627815de8050783c0ff7b04c62c5fc709f3ff2c3cb5072ede4d66c5aa6b7))
* **web:** explain errors and offer technical details to copy ([#54](https://github.com/ferrofolio/ferrofolio/issues/54)) ([8020946](https://github.com/ferrofolio/ferrofolio/commit/802094640e136949d834fd3d7deaaef7801d427d2dea0d452679fe79edcf3a1c))
* **web:** rename accounts on their detail page ([#56](https://github.com/ferrofolio/ferrofolio/issues/56)) ([fe44f7a](https://github.com/ferrofolio/ferrofolio/commit/fe44f7abf5e2af8176f27b29758f65a57c30f8b180867aaa3075bb35bd164e47))
* **web:** upload the Enable Banking key file with a button ([#40](https://github.com/ferrofolio/ferrofolio/issues/40)) ([4441196](https://github.com/ferrofolio/ferrofolio/commit/4441196ff9ae63a764927dc0077d2bae8a6f7605e84d46c1cf3280ce120642fa))


### Bug fixes

* add an Enable Banking application again only once it is removed ([#63](https://github.com/ferrofolio/ferrofolio/issues/63)) ([2c4a424](https://github.com/ferrofolio/ferrofolio/commit/2c4a42438cbf807ebef253eb5bf6f0abf86f1b5d6bb5010fc8f38f4b571082eb))
* connect a bank while another one is syncing ([#61](https://github.com/ferrofolio/ferrofolio/issues/61)) ([3afdb19](https://github.com/ferrofolio/ferrofolio/commit/3afdb19b65c15d674ee7e10c4aa2391e30768c2bf45d0b5c33477185c35059b6))
* keep backend and web images on the same version ([#52](https://github.com/ferrofolio/ferrofolio/issues/52)) ([1618890](https://github.com/ferrofolio/ferrofolio/commit/1618890c6c33ff780f09c2a473b58616fedca5e03603245ad3302b14f367bc37))
* keep names, account data and login secrets out of the log ([#59](https://github.com/ferrofolio/ferrofolio/issues/59)) ([c4332c0](https://github.com/ferrofolio/ferrofolio/commit/c4332c08032e8e2dd63988779dc10e35e9498397d6e0400dafbf51d412f32384))
* remove a login method while something else is being saved ([#62](https://github.com/ferrofolio/ferrofolio/issues/62)) ([87c0148](https://github.com/ferrofolio/ferrofolio/commit/87c0148a765faa9c80fd7acdca6f66cbb089d96ec01686053776713316b9f50d))
* show the bank history after an update without waiting for the bank ([#57](https://github.com/ferrofolio/ferrofolio/issues/57)) ([2308a16](https://github.com/ferrofolio/ferrofolio/commit/2308a161837bff0686be6cb77fa07ef87eddbbf95ed6decf7290d59a26a8f392))
* **web:** show a short message when a passkey prompt is cancelled ([#39](https://github.com/ferrofolio/ferrofolio/issues/39)) ([5481e12](https://github.com/ferrofolio/ferrofolio/commit/5481e124abc849e1c6275ad350cb74dd6c71f5b45dd6ba8159568e4d801eba05))
* **web:** size cards to their content ([#55](https://github.com/ferrofolio/ferrofolio/issues/55)) ([49077be](https://github.com/ferrofolio/ferrofolio/commit/49077be879ebb28a68ce6f0b522a24b71e16d3cd299b9b1c78bb676e3b2a128d))

## [0.2.0](https://github.com/ferrofolio/ferrofolio/compare/v0.1.0...v0.2.0) (2026-12-22)


### Features

* bank sync via Enable Banking ([#22](https://github.com/ferrofolio/ferrofolio/issues/22)) ([0321c89](https://github.com/ferrofolio/ferrofolio/commit/0321c8923bea50cd8590e0fd8106c4a743b66d7eee70a4b88bf70afc48c77651))
* CSV export of accounts and the whole portfolio ([#25](https://github.com/ferrofolio/ferrofolio/issues/25)) ([a5ce326](https://github.com/ferrofolio/ferrofolio/commit/a5ce3267ed02f3d97506fbc2f14728931ede828fd51b5119316f7a6a0903b74d))
* CSV import for broker exports and bank statements ([#24](https://github.com/ferrofolio/ferrofolio/issues/24)) ([427cc28](https://github.com/ferrofolio/ferrofolio/commit/427cc28eacbd209cd955b7bd1bcc609b49529f14f8590f851ad86f2c3376e04c))
* interest on cash accounts ([#21](https://github.com/ferrofolio/ferrofolio/issues/21)) ([5f24b7b](https://github.com/ferrofolio/ferrofolio/commit/5f24b7bf5ca25664be4ceabf226ab6c31cbf58f25fd8e1723b7560416cde0b1e))
* performance with TTWROR and XIRR ([#23](https://github.com/ferrofolio/ferrofolio/issues/23)) ([49e511b](https://github.com/ferrofolio/ferrofolio/commit/49e511bdc59551a7efabbee88382f7284fa3eeb0746c8f413ba27f96be1036ec))
* show the build in the web UI and point to new releases ([#31](https://github.com/ferrofolio/ferrofolio/issues/31)) ([cf8cffd](https://github.com/ferrofolio/ferrofolio/commit/cf8cffdc047607703fe97eae1ac763eba6fc5c67753f843aca34982283a790c9))


### Bug fixes

* **web:** centre header navigation and align logo with nav labels ([#26](https://github.com/ferrofolio/ferrofolio/issues/26)) ([4aec654](https://github.com/ferrofolio/ferrofolio/commit/4aec6548c05438c7994f257033f0852fc08e6c10ceef9a8f70ba4d540d59aa99))
