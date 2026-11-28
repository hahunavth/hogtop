# Changelog

## [0.1.1](https://github.com/hahunavth/hogtop/compare/v0.1.0...v0.1.1) (2026-11-28)


### Bug Fixes

* **release:** publish the npm tarball by its path ([74328cf](https://github.com/hahunavth/hogtop/commit/74328cf3deecab4d708ce1cd36a4b02168344b85))

## 0.1.0 (2026-11-28)


### Features

* **bench:** hold real memory and report worker times ([322fa76](https://github.com/hahunavth/hogtop/commit/322fa7652ad1030856068fb8d24558b724efd5da))
* **observe:** attribute every process and container to one owner ([d4c7e06](https://github.com/hahunavth/hogtop/commit/d4c7e0656f8ec2cf3562adda64e37db491a3f687))
* **observe:** read cores, memory and swap ([a630cdb](https://github.com/hahunavth/hogtop/commit/a630cdb15e6aacfdb1c08c942873d4520ac0c490))
* **queue:** run a command when the budget has room ([d218df7](https://github.com/hahunavth/hogtop/commit/d218df7b109ceb13353dc4a529a767a521eb826d))
* **queue:** state file, liveness locks and the admission function ([d3f8112](https://github.com/hahunavth/hogtop/commit/d3f8112ebb7e7966a8242a5f71528e8fd204e674))
* **release:** publish the crate, the npm package and the formula ([e5088b4](https://github.com/hahunavth/hogtop/commit/e5088b49a0716ac1303d655aa488fd35ecb14db9))
* **view:** build one view model from a sample, the queue and the time ([16a9f49](https://github.com/hahunavth/hogtop/commit/16a9f49ef8cb89e3446291938301ca35f245c7d6))
* **view:** lay out the screen as text for a width ([edf607f](https://github.com/hahunavth/hogtop/commit/edf607fea0551358c1305dba4104fed0e8a5ee7e))
* **view:** print one sample with --once and --once --json ([6714584](https://github.com/hahunavth/hogtop/commit/6714584e138d826075bddc6dc733818c1e976822))
* **view:** read the queue's line without writing to it ([aa77cad](https://github.com/hahunavth/hogtop/commit/aa77cade997049406ea058ee439e4d3ef8e44442))
* **view:** show the live screen with selection, details, sort and help ([1e33134](https://github.com/hahunavth/hogtop/commit/1e3313446e76450dec4d5bca6e7a8e6b0000d252))


### Bug Fixes

* **bench:** count worker overlap and order sessions by finish ([084e88f](https://github.com/hahunavth/hogtop/commit/084e88f15d8f5c43a20a7d67dfa82eb86a2bd617))
* **bench:** read the load baseline before the release build ([95759fb](https://github.com/hahunavth/hogtop/commit/95759fb9a7c849c6a16d49717ee9df4d06347af6))
* **bench:** report the memory the suites hold ([5700f8c](https://github.com/hahunavth/hogtop/commit/5700f8c0f46a51dfe1b1c6b52bc490034eec338c))
* **bench:** size memory from available memory and time out a run ([a5bffe5](https://github.com/hahunavth/hogtop/commit/a5bffe5cb9d5b7b033fc98a7868efbc0ecebc9fc))
* **observe:** bound each engine request and each read, then back off ([053f345](https://github.com/hahunavth/hogtop/commit/053f345e582ec3a495bc73b4246c1e2831094e13))
* **observe:** inspect a container again when it restarted ([f3d3e92](https://github.com/hahunavth/hogtop/commit/f3d3e9254d974fd1f9a970deb28b1597ecf09d4e))
* **observe:** leave a container's processes to the container ([bfd81ce](https://github.com/hahunavth/hogtop/commit/bfd81ce8c0046f385e36a614f8179148c5afb46c))
* **observe:** leave an exited pid out of the details table ([e1b039b](https://github.com/hahunavth/hogtop/commit/e1b039be91ed81ef07bbc7e07f830e6f40530501))
* **observe:** mark heavy work that skipped the queue ([ab6dc60](https://github.com/hahunavth/hogtop/commit/ab6dc60776283f09a1bb0df66a75d962b7e4cad5))
* **observe:** measure container CPU between the engine's read times ([da13ad7](https://github.com/hahunavth/hogtop/commit/da13ad7917b182c287bd328bae263c86137a44f5))
* **observe:** read DOCKER_CONTEXT before currentContext ([28fd0e3](https://github.com/hahunavth/hogtop/commit/28fd0e3f24484175eea86542890eb2d9caab6196))
* **observe:** return an error for a chunk size that overflows ([5f99711](https://github.com/hahunavth/hogtop/commit/5f9971169b42e340b9f54d53b27df5bea662d783))
* **observe:** use the first Docker socket that accepts a connection ([554ee61](https://github.com/hahunavth/hogtop/commit/554ee61b42ca5da9b8edf68ba72e6d0726aafcaa))
* **queue:** admit against the smallest budget among live callers ([2ddca3e](https://github.com/hahunavth/hogtop/commit/2ddca3e1e7042832198a01470d30dba863c87c82))
* **queue:** admit only the head of the line ([81c2eb2](https://github.com/hahunavth/hogtop/commit/81c2eb2c5293cf63072fef342d2fc147257b706c))
* **queue:** check that HOGTOP_HELD names a slot this process holds ([19b36d6](https://github.com/hahunavth/hogtop/commit/19b36d6a73387add56918b1630bec65278865ce8))
* **queue:** compare the terminal's foreground with hogtop's own group ([fe774cc](https://github.com/hahunavth/hogtop/commit/fe774cc89be2d9b991ab6d678e57d36fae57e5d4))
* **queue:** end hogtop with the signal that ended the command ([1dcd495](https://github.com/hahunavth/hogtop/commit/1dcd495421b4a212a5907121421342a5d026ee4a))
* **queue:** exit 125 on a usage error ([f2c1021](https://github.com/hahunavth/hogtop/commit/f2c1021bd477135be9cc5fd8e617d20085518dc3))
* **queue:** forward only signals that were sent to hogtop alone ([155d9cc](https://github.com/hahunavth/hogtop/commit/155d9ccd501167d3d91dfaa85c82b7c0d2b4e0df))
* **queue:** keep one record file per holder and per waiter ([7314bfb](https://github.com/hahunavth/hogtop/commit/7314bfb7ec7db9f251aacffd514dbf90dbc32126))
* **queue:** match a pass's record file by device and inode ([5696b26](https://github.com/hahunavth/hogtop/commit/5696b2610f889251ecea17f59876660aa6f9110d))
* **queue:** order the line by ticket, not by the wall clock ([528410a](https://github.com/hahunavth/hogtop/commit/528410afd9d58469adf8a4cb3466c0908dd2c3f7))
* **queue:** poll every 20 ms near the head of the line ([572bb3d](https://github.com/hahunavth/hogtop/commit/572bb3d70c881136e3c3464fb10a604faebd6bf9))
* **queue:** record the wrapper's pid on each holder ([6dc9c87](https://github.com/hahunavth/hogtop/commit/6dc9c87ef57a6c36cd38238258f4ce994986cc51))
* **queue:** refuse a queue folder on a network file system ([55d9de8](https://github.com/hahunavth/hogtop/commit/55d9de89e48fccaae3d6ee9c661a5890cd64fb9e))
* **queue:** refuse a queue folder that is a symbolic link ([f21972a](https://github.com/hahunavth/hogtop/commit/f21972a7f6de6be8d7230850ee1a099149208f8f))
* **queue:** say how long a call waited when it gives up with 75 ([8a3626b](https://github.com/hahunavth/hogtop/commit/8a3626b054d334d2bd94677ea350c8f4a06c2ac9))
* **queue:** say that HOGTOP_CPUS is always set ([efd12c3](https://github.com/hahunavth/hogtop/commit/efd12c3fc2eb44dec61ed6697f84d27576738a87))
* **queue:** say why the queue lost the ticket ([09a939c](https://github.com/hahunavth/hogtop/commit/09a939c82336923fc3d3cdd8a8e804c784c34e52))
* **queue:** treat a record with a budget of zero as damaged ([96db8d1](https://github.com/hahunavth/hogtop/commit/96db8d125a5e84cc44d89fe2383b784085fa7f47))
* **queue:** wait forever when --max-wait is past the end of the clock ([9977796](https://github.com/hahunavth/hogtop/commit/99777960a62a8e66b8146d51c9c538099c2b6eac))
* **release-please:** look for the tag the owner pushes ([56a2779](https://github.com/hahunavth/hogtop/commit/56a277907824714e831274937b765a98e14a5fdf))
* **release:** build the Apple silicon archive on macos-15 ([b22d8bf](https://github.com/hahunavth/hogtop/commit/b22d8bf688b42a893449a10d3d53a659507439f6))
* **view:** fit `59s left` in the kept column ([6cdf9aa](https://github.com/hahunavth/hogtop/commit/6cdf9aa21bea55610a56f797e647af8fc1c7dfbb))
* **view:** fold a session into the quiet row by its CPU alone ([e60dfdf](https://github.com/hahunavth/hogtop/commit/e60dfdf51e605d2247289c937c94073d17081c26))
* **view:** note workers above half the cores, not the budget ([54cb9c9](https://github.com/hahunavth/hogtop/commit/54cb9c9943b0ad639fbcab80640a59c9606034cb))
* **view:** quit on Ctrl-C ([8756ceb](https://github.com/hahunavth/hogtop/commit/8756ceb2e27e098104233f18c5d92abc3ddd98d8))
* **view:** read the queue without blocking and say when it is busy ([08d3cb0](https://github.com/hahunavth/hogtop/commit/08d3cb02e47a79aad5bde0d7c2c9f5c5ad1bdd3a))
* **view:** restore the terminal from a signal thread ([7b02e02](https://github.com/hahunavth/hogtop/commit/7b02e0220f692c885a91bb9215bacb9c80a6058b))
* **view:** restore the terminal on SIGTERM, SIGHUP and a failed start ([9f460a3](https://github.com/hahunavth/hogtop/commit/9f460a352309d46313bb409a4c3c19f1207d6deb))
* **view:** show `other processes` only beside workloads ([39b771e](https://github.com/hahunavth/hogtop/commit/39b771e14ff88287cc69dc2dba0f50d17d6ccbd5))
* **view:** show control characters as a placeholder ([dfe046b](https://github.com/hahunavth/hogtop/commit/dfe046ba3d312ac1f0276de8b92669474185d1f2))
* **view:** show control characters in the queue reason ([a5875fb](https://github.com/hahunavth/hogtop/commit/a5875fb151f30f2212a48e99dab34a256125fa58))
* **view:** take the header CPU from the machine's global use ([a079446](https://github.com/hahunavth/hogtop/commit/a0794461dca49de47aa34c81bb05bb91b5db16ba))
