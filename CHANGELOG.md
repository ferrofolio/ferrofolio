# Changelog

## [0.5.0](https://github.com/ferrofolio/ferrofolio/compare/v0.4.0...v0.5.0) (2027-01-02)


### ⚠ BREAKING CHANGES

* switch to English and add German as a translation ([#112](https://github.com/ferrofolio/ferrofolio/issues/112))

### Features

* back up the database automatically and restore it ([#86](https://github.com/ferrofolio/ferrofolio/issues/86)) ([8f11b62](https://github.com/ferrofolio/ferrofolio/commit/8f11b62ad16814d110fd80d8cae59330baff7cd2a6f49b94c4c1a972deb74fb7))
* list and make backups in the web UI ([#107](https://github.com/ferrofolio/ferrofolio/issues/107)) ([f65347e](https://github.com/ferrofolio/ferrofolio/commit/f65347e4c44d1ea8dc2a7edc966b0999be99b3bf7446de6319a6fa945f555de0))
* restore backups in the web UI while the server runs ([#118](https://github.com/ferrofolio/ferrofolio/issues/118)) ([f24d149](https://github.com/ferrofolio/ferrofolio/commit/f24d149349ceff3187be638c203f893f38e5d5c3f6352578cccbb0420d6f29ce))
* switch to English and add German as a translation ([#112](https://github.com/ferrofolio/ferrofolio/issues/112)) ([19134de](https://github.com/ferrofolio/ferrofolio/commit/19134de30ca485faa10a82dda34df4248f1ebe70a4a894f2fa61689bd14ca783))
* **web:** make the web UI installable and readable without a connection ([#104](https://github.com/ferrofolio/ferrofolio/issues/104)) ([e8855d7](https://github.com/ferrofolio/ferrofolio/commit/e8855d7f9fd59956d9ad732fff8ba421715a774eaf82d496d190840c79494dfd))


### Bug fixes

* **server:** refuse oversized Enable Banking keys ([#109](https://github.com/ferrofolio/ferrofolio/issues/109)) ([b462460](https://github.com/ferrofolio/ferrofolio/commit/b462460160dcda74bb0e1e188f409818a817cb0efe592067c392887655eaa1b9))
* store every value in one format and settle ambiguous numbers and dates ([#115](https://github.com/ferrofolio/ferrofolio/issues/115)) ([52b86dd](https://github.com/ferrofolio/ferrofolio/commit/52b86ddcc3a26b689b2d8a0bff6efe382451665ee6a9381689f35486e3b2ac2a))
* update rsa to close a timing side channel ([#106](https://github.com/ferrofolio/ferrofolio/issues/106)) ([538e8d5](https://github.com/ferrofolio/ferrofolio/commit/538e8d5e8bd845d3062ed59f6df68729eb35753adfac6774c8edf5b3986d7a36))

## [0.4.0](https://github.com/ferrofolio/ferrofolio/compare/v0.3.0...v0.4.0) (2026-12-30)


### ⚠ BREAKING CHANGES

* **auth:** ask for confirmation before linking single sign-on ([#84](https://github.com/ferrofolio/ferrofolio/issues/84))
* **auth:** ask for confirmation before adding a passkey ([#83](https://github.com/ferrofolio/ferrofolio/issues/83))
* end bank consents before a portfolio is deleted ([#70](https://github.com/ferrofolio/ferrofolio/issues/70))

### Features

* **auth:** ask for confirmation before adding a passkey ([#83](https://github.com/ferrofolio/ferrofolio/issues/83)) ([b14b149](https://github.com/ferrofolio/ferrofolio/commit/b14b149eeda9bff937aa01530ba7349835dda612f1afc78749f353e32eddaf4e))
* end bank consents before a portfolio is deleted ([#70](https://github.com/ferrofolio/ferrofolio/issues/70)) ([41ee6d5](https://github.com/ferrofolio/ferrofolio/commit/41ee6d53a48bf16042e9b52d3480c4e9fe2eba82035c06746165ca682c3bfe36))
* **web:** change the password in the settings ([#71](https://github.com/ferrofolio/ferrofolio/issues/71)) ([6d2a930](https://github.com/ferrofolio/ferrofolio/commit/6d2a93068dfd3069445ab64c6b929e8deef33d0d478f503493075403db41136b))


### Bug fixes

* **auth:** ask for confirmation before linking single sign-on ([#84](https://github.com/ferrofolio/ferrofolio/issues/84)) ([7926f4d](https://github.com/ferrofolio/ferrofolio/commit/7926f4d1b54625f67a32d9673e8582f694bca10261ceb69f255ebe129d4ab0f7))
* **auth:** limit parallel password checks and guesses ([#73](https://github.com/ferrofolio/ferrofolio/issues/73)) ([b9e2ecf](https://github.com/ferrofolio/ferrofolio/commit/b9e2ecfc3aa721a6e557cd4e739a7837b6b5f70c92ca488cc3066934b68bbfd1))
* keep prices and exchange rates coming after an outage ([#74](https://github.com/ferrofolio/ferrofolio/issues/74)) ([08489e6](https://github.com/ferrofolio/ferrofolio/commit/08489e61ec310304dd42015c7a41eab09e89570bc3b30e10792f982778af06b5))
* keep the amounts of low-priced units exact ([#76](https://github.com/ferrofolio/ferrofolio/issues/76)) ([e141917](https://github.com/ferrofolio/ferrofolio/commit/e1419173d3a270882af7ab1c06e0e29adb0116c48748930bdcf49e01be0facfc))
* let columns be chosen when the import does not know them ([#77](https://github.com/ferrofolio/ferrofolio/issues/77)) ([d20505e](https://github.com/ferrofolio/ferrofolio/commit/d20505e2d7f6ee1a2196d9c3b1fa573f7e7f275a8d1cd5a513273b25e01f60c9))
* refuse dates and amounts beyond anything real ([#75](https://github.com/ferrofolio/ferrofolio/issues/75)) ([eab9257](https://github.com/ferrofolio/ferrofolio/commit/eab9257aecdb5b9d2119db9bdf9a7bcaf51e1505894df1da988281acba683681))
* refuse positions in the import preview that cannot be added ([#85](https://github.com/ferrofolio/ferrofolio/issues/85)) ([f6d80ac](https://github.com/ferrofolio/ferrofolio/commit/f6d80ac2c084234933d660dc7368fd4307ffdc09f1364ea3d519eaf6cdb362a3))
* **server:** check sales in the import preview by day ([#82](https://github.com/ferrofolio/ferrofolio/issues/82)) ([8756422](https://github.com/ferrofolio/ferrofolio/commit/87564223e79faec1838396f6dd2d23f6da6311a9e12f32cdb742bb375a94e2d7))
* **web:** ask before something is deleted ([#78](https://github.com/ferrofolio/ferrofolio/issues/78)) ([04bd326](https://github.com/ferrofolio/ferrofolio/commit/04bd326014b53b1b041dfeee86747d0bf75648d5feca6495fde67873dbaf3059))
* **web:** mark the invalid field in the savings goal form ([#72](https://github.com/ferrofolio/ferrofolio/issues/72)) ([c17a8ba](https://github.com/ferrofolio/ferrofolio/commit/c17a8ba8ae21a50c5f423937cfd1160bfc26f4b7263d96a1fcff25645073e785))
* **web:** say when the purchase cost is missing for the depot gain ([#69](https://github.com/ferrofolio/ferrofolio/issues/69)) ([9626745](https://github.com/ferrofolio/ferrofolio/commit/9626745cc15fa55c7cc62b3521949650246aa5edba2943dda736fd610ec46f26))
* **web:** show the right sign for a change from a negative balance ([#79](https://github.com/ferrofolio/ferrofolio/issues/79)) ([2586018](https://github.com/ferrofolio/ferrofolio/commit/2586018ed76b8c4b8d487bcbd7977a6ae2895762a2827bfbb7e5300c231dcc6f))
* **web:** work out the depot gain in percent per currency ([#68](https://github.com/ferrofolio/ferrofolio/issues/68)) ([e123f2e](https://github.com/ferrofolio/ferrofolio/commit/e123f2e243281b32207f7beeb20c097817b373d97cf0c1a1f7adbd7d92e13820))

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
