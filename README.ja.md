# rigtop

<img src="crates/rigtop-gui/assets/rigtop.svg" alt="rigtop のアイコン" width="96" align="right">

[![crates.io](https://img.shields.io/crates/v/rigtop.svg)](https://crates.io/crates/rigtop) [![CI](https://github.com/akivajp/rigtop/actions/workflows/ci.yml/badge.svg)](https://github.com/akivajp/rigtop/actions/workflows/ci.yml)

> **開発中です（1.0 より前）。** TUI と GUI は Linux・Windows・macOS で動きます（macOS は Apple Silicon。利用者による動作確認のみで、ほかの OS ほど試せていません）。

ワークステーション・ノート PC・NAS 向けのシステムモニターです。btop の代わりに使え、ストレージの健康状態、プロセスごとの GPU 使用量、SSH でつないだ複数のホストまで見られます。画面は次の2種類で、計測の部分は共通です。

- **`rigtop`** — ターミナル UI（TUI）
- **`rigtop-gui`** — ネイティブ GUI（WebView 不使用）。btop 風の配置で、各パネルの大きさを変えられる

[English README](README.md) | [Türkçe README](README.tr.md)

![rigtop の TUI でデモの3台を巡回: ワークステーション・ノート PC・NAS を並べたオーバービュー、続いて CPU の各コアとクロック、GPU 2枚、SMART と btrfs RAID を含むストレージの状態、ネットワークのアドレス、コンテナや仮想マシンと GPU の使用率付きのプロセス一覧を出すワークステーション、最後に故障しかけのドライブ・RAID の再同期・ZFS・UPS を出す NAS](docs/images/rigtop-tui-tour.gif)

## 目標

- btop のように、CPU（全体・コアごと・温度・クロック）、すべての GPU、メモリ、ストレージ、ネットワーク、プロセス一覧（終了・強制終了もできます）を1画面で見られます。
- ほかのモニターがあまり扱わない**ストレージの健康状態**も見られます。対象は、mdadm の状態と再同期の進み具合、ZFS のプール（raidz・mirror などの構成、ドライブごとの状態と読み書き・チェックサムのエラー回数、直近の scrub、データのエラー）、btrfs の RAID 構成とデバイスごとのエラー回数、NVMe の温度、SMART です。ZFS の詳細は `zpool status` から読み取るため、多くの環境で root 権限は不要です。ZFS の読み込みキャッシュ（ARC）はメモリ欄に別行で表示し、解放できる分は使用中ではなく空きメモリに数えるため、ZFS を使うマシンがメモリ不足に見えることはありません。
- プロセスごとに、GPU 使用率と VRAM、ディスク I/O、動いているコンテナや仮想マシン（Linux の Docker・Podman・Kubernetes・LXC・systemd-nspawn・libvirt・Proxmox VE）が分かります。GPU の値は、NVIDIA では NVML から、Linux の AMD・Intel ではドライバから読みます（AMD・Intel は自分のユーザーのプロセスの分だけ）。使用率は最も忙しいエンジンの値なので、動画の変換ではエンコーダーの使用率になります。推論サーバー（vLLM・SGLang・llama-server など）には、動かしているモデルとポートも表示します。
- CPU と GPU の消費電力の合計、ファンの回転数（系統ごとに好きな名前を付けられます）、[Network UPS Tools](#upsnetwork-ups-tools) 経由で UPS の状態が分かります。
- **SSH だけで複数のホストを監視できます**。`rigtop --agent` が標準入出力で計測値を送るので、常駐プロセスもポート開放も不要です。

![NAS での rigtop の TUI: 代替処理済みセクタで SMART の警告が出たドライブ、ディスクごとの使用率と応答時間、md の RAID5 の再同期、ZFS のミラーと直近の scrub、メモリ欄の ZFS の読み込みキャッシュ（ARC）、消費電力の隣の UPS](docs/images/rigtop-tui-nas.png)

## インストール

Linux（x86_64・aarch64、glibc 2.35 以降）と macOS（Apple Silicon）では、インストールスクリプトで `~/.local/bin` にインストールできます（`sudo` は不要）。もう一度実行すると更新できます。

```sh
curl -fsSL https://github.com/akivajp/rigtop/releases/latest/download/install.sh | sh
```

最新のリリースから環境に合ったアーカイブを選び、`SHA256SUMS` と照合してからインストールします。オプション（バージョンの指定、インストール先の変更、TUI だけのインストール）は `sh` の後ろに `-s -- --help` を付けると表示されます。先にスクリプトの中身を確認する場合:

```sh
curl -fsSLO https://github.com/akivajp/rigtop/releases/latest/download/install.sh
less install.sh && sh install.sh
```

Windows 11 では、[Microsoft Store](https://apps.microsoft.com/detail/9n6jmv1qndck) からのインストールがおすすめです。Store アプリからでも、端末で winget を使ってもインストールできます（どちらも同じパッケージです。winget では `msstore` ソースの `9N6JMV1QNDCK`）。

```powershell
winget install rigtop
```

署名済みなので SmartScreen の警告が出ず、更新も Store 経由で届きます。スタートメニューに rigtop（GUI）が追加され、端末では `rigtop`（TUI）が使えます。Store 版は次の点が異なります。

- 設定と警告の履歴は、パッケージ専用のフォルダー `%LOCALAPPDATA%\Packages\C2B504BA.rigtop_1raghr5p0ryyw\LocalState` に保存します（GUI の「config…」と `rigtop --edit-config` はここのファイルを開きます）。アンインストールすると一緒に削除されます。
- 新しいリリースの確認と自己更新は行いません（Store が更新を管理します）。
- 「set up…」は [LibreHardwareMonitor](#librehardwaremonitor-で温度ファンcpu-の消費電力を表示する) を自動インストールする代わりに、設定手順を案内します（Store アプリはドライバを伴うほかのソフトをインストールできないため）。
- `rigtop-gui` コマンドはありません（Store パッケージが持てるコマンドは 1 つです）。GUI はスタートメニューから起動し、`rigtop --demo` などのオプションは `rigtop` で使えます。

このほか、後述の Scoop と zip でもインストールできます（Microsoft Store を無効にしている環境でも使えます）。

**更新**: rigtop は起動時と1時間ごとに、github.com で新しいリリースが出ていないか確認します（最新リリースの確認のみで、ローカルの情報は送信しません）。新しいバージョンがあると見出しに表示し（TUI は `U`、GUI はボタン。GUI はデスクトップ通知も表示）、実行中の rigtop をそのバージョンに置き換えられます。新しいバージョンは再起動後に有効になります（GUI には再起動ボタンがあります）。`cargo install` やパッケージマネージャーでインストールしたものは書き換えず、更新用コマンドを案内します。Windows では rigtop を終了してから `scoop update rigtop` を実行するか、新しい zip で上書きしてください（Microsoft Store 版は Store が更新します）。[設定](#設定)の `[updates]` で、確認の間隔を変えたり、確認（`check = false`）や通知（`notify = false`）を止めたりできます。

または、[Releases](https://github.com/akivajp/rigtop/releases) ページから環境に合ったアーカイブを取得し、中のバイナリを `PATH` の通った場所に置いてください。

| アーカイブ | 中身 |
|---|---|
| `x86_64-unknown-linux-gnu` | `rigtop`、`rigtop-gui`（glibc 2.35 以降） |
| `aarch64-unknown-linux-gnu` | `rigtop` |
| `x86_64-pc-windows-msvc` | `rigtop.exe`、`rigtop-gui.exe` |
| `aarch64-pc-windows-msvc` | `rigtop.exe`、`rigtop-gui.exe`（Arm 版 Windows） |
| `aarch64-apple-darwin` | `rigtop`、`rigtop-gui`（署名なし） |

チェックサムは `SHA256SUMS` にあります。Rust の環境（1.95 以降）があれば、[crates.io](https://crates.io/crates/rigtop) からインストールすることもできます。

```sh
cargo install rigtop rigtop-gui
```

Debian と Ubuntu（22.04 以降）向けには、Releases ページに `.deb` パッケージもあります（`amd64` は GUI とメニュー項目付き、`arm64` は TUI のみ）。

```sh
sudo apt install ./rigtop_*_amd64.deb
```

[deb-get](https://github.com/wimpysworld/deb-get) からもインストールできます（新しい版は `deb-get upgrade` で入ります）。

```sh
deb-get install rigtop
```

Windows では [Scoop](https://scoop.sh) も使えます。[akivajp のバケット](https://github.com/akivajp/scoop-bucket)からインストールします（スタートメニューに rigtop-gui が登録され、`scoop update rigtop` で更新できます）。Scoop の既定のバケット（main・extras）には無いので、先にバケットを追加してください（追加するまでは `scoop search rigtop` でも見つかりません）。

```powershell
scoop bucket add akivajp https://github.com/akivajp/scoop-bucket
scoop install akivajp/rigtop
```

以前に定義ファイルの URL からインストールした場合は、更新が届くように、バケットの README の手順でバケットへ切り替えてください。

[Homebrew](https://brew.sh)（Apple Silicon の macOS、Linux）では、[akivajp/tap](https://github.com/akivajp/homebrew-tap) からインストールできます（`brew upgrade rigtop` で更新できます）。

```sh
brew install akivajp/tap/rigtop
```

Arch Linux とその派生では、[`packaging/aur/rigtop/PKGBUILD`](packaging/aur/rigtop/PKGBUILD) でパッケージを作れます（AUR のアカウント登録が再開したら、AUR にも登録する予定です）。

```sh
git clone https://github.com/akivajp/rigtop.git
cd rigtop/packaging/aur/rigtop && makepkg -si
```

AUR には、リリースのバイナリをそのまま入れる [`rigtop-bin`](https://aur.archlinux.org/packages/rigtop-bin) もあります（有志の方が管理しているパッケージで、TUI のみ）。

```sh
yay -S rigtop-bin
```

### アンインストール

| 入れ方 | 削除の方法 |
|---|---|
| インストールスクリプト | `rm ~/.local/bin/rigtop ~/.local/bin/rigtop-gui` |
| `.deb` | `sudo apt remove rigtop` |
| Microsoft Store・winget | 設定 → アプリ → インストールされているアプリ → rigtop → アンインストール、または `winget uninstall rigtop`（設定も一緒に消えます） |
| Scoop | `scoop uninstall rigtop` |
| Homebrew | `brew uninstall rigtop` |
| `cargo install` | `cargo uninstall rigtop rigtop-gui` |
| PKGBUILD・`rigtop-bin` | `sudo pacman -R rigtop`（または `rigtop-bin`） |
| アーカイブ | 展開したファイルを削除 |

次のものは別に残るので、使っていた場合は削除してください。[SMART の収集](#smart-と-btrfs-の-scrub-結果任意)は `sudo rigtop --uninstall-collector` で、集めたファイルごと削除できます。[CPU 電力](#cpu-の消費電力rapl)の udev ルールは `/etc/udev/rules.d/90-rigtop-rapl.rules` です。設定は `~/.config/rigtop/`（Windows は `%APPDATA%\rigtop\`）に、GUI のウィンドウの配置は `~/.local/share/rigtop/`（macOS は `~/Library/Application Support/rigtop/`、Windows は `%APPDATA%\rigtop\data\`）にあります。Microsoft Store 版はどちらもパッケージのフォルダーの中にあり、アンインストールすると一緒に消えます。GUI から LibreHardwareMonitor を入れた場合は `winget uninstall LibreHardwareMonitor.LibreHardwareMonitor` で削除できます。

## 使い方

```sh
rigtop          # TUI
rigtop-gui      # GUI
rigtop --help   # オプション（--interval-ms、--config、--host、--dump-json など）
```

リポジトリを clone している場合は `cargo run --release -p rigtop`（または `rigtop-gui`）でも起動できます。オプションは `--` の後ろに付けます。

`--demo`（TUI・GUI 共通）を付けると、実際の計測値の代わりに、架空の3台のデータを表示します。操作を試すのに使えます（このページのスクリーンショットもこれで撮っています）。

| キー | 動作 |
|---|---|
| `↑` `↓` `PgUp` `PgDn` `Home` `End` | プロセスを選ぶ。選ぶまでは、並びが変わっても常に先頭の行が選ばれている（`Home` でこの状態に戻る） |
| `←` `→` / `r` | 並べ替えの列を変える / 逆順にする |
| `/` | 名前・コマンド・ユーザー・コンテナ・pid、または `:8080` のように[ポート](#待ち受けポート)で絞り込む。`!firefox` のように先頭に `!` を付けると、該当するものを除く（`Enter` で確定、`Esc` で解除。入力中は `Ctrl+W` で1語、`Ctrl+U` で全部を消し、`↑` `↓` で選べる） |
| `e` | ツリー表示: プロセスを親プロセスの下に階層表示（同じ階層内は現在の並べ替え順。絞り込み中は一致したプロセスの親も表示） |
| `Space` / `E` | ツリー表示で、選んだプロセス / 全体を畳む・開く。畳んだ行は `▸ 名前 +3` と表示し、そのプロセスと下にある3プロセスの合計を出す（並べ替えも合計で行う）。`k`・`p`・`[` などの操作は、畳んだ行でもそのプロセス1つだけに効く。`E` では最初のプロセス（pid 1）は畳まない。絞り込み中はすべて開いて表示する。畳んだ状態は rigtop を終了するまで保持 |
| `t` | カーネルスレッドの表示を切り替える |
| `v` | ホスト画面のパネル表示を切り替える: `m` メモリ、`g` GPU、`s` ストレージ、`n` ネットワーク、`p` プロセス（`[tui] hidden_panels` に保存）、`w` ウィジェット列。空いた場所には残りのパネルが広がる |
| `Enter` | 選んだプロセスの詳細: 親プロセス、ユーザー、コンテナ、開始時刻、使用量、[待ち受けポート](#待ち受けポート)、コマンドライン全体（収まらないときは `PgUp` `PgDn` でスクロール、`Enter` か `Esc` で閉じる） |
| `x` | 選んだプロセスが終わったら知らせる（学習ジョブなど）: 警告の履歴（`a`）・ステータス行・端末のベル。遠隔ホストには rigtop 0.19 以降が必要 |
| `k` / `K` | 選んだプロセスに SIGTERM / SIGKILL を送る（送る前に確認する） |
| `p` | 選んだプロセスを一時停止（SIGSTOP、送る前に確認する）、止まっていれば再開（SIGCONT）。停止中は `stopped` と表示（Linux・macOS。遠隔ホストには rigtop 0.22 以降が必要） |
| `C` | コンテナごとの使用量（プロセス数・CPU・メモリ・GPU）をプロセス表の上に出す。`/` でその名前を入力すると、該当コンテナのプロセスだけを絞り込める |
| `G` | 同じ名前のプロセスをプログラムごとにまとめ、プロセス数・CPU・メモリ・ディスク・GPU・VRAM の合計を出す。`Enter` で選んだプログラムのプロセスを一覧し、`Esc` で戻る。終了・一時停止・優先度の変更は、まとめた行ではなく個々のプロセスに対して行う。絞り込みと `t` で表示しているプロセスだけを合計する |
| `]` / `[` | 選んだプロセスの優先度を nice 値で 5 下げる / 上げる（上げるには root が必要。Linux・macOS。遠隔ホストには rigtop 0.22 以降が必要） |
| `n` | 表示するネットワークインターフェースを切り替える |
| `i` | インターフェースのアドレス（`[network] public_ip` を有効にしたときはグローバル IP も）の表示を切り替える。スクリーンショットを撮る前など |
| `+` / `-` | 更新間隔を長く / 短くする（終了するまで。ふだんの間隔は[設定](#設定)の `[sampling] interval` で決める） |
| `U` | 見出しに新しいリリースが出ているとき、ローカルの rigtop をそのバージョンに更新する（実行前に確認。再起動後に有効） |
| `u` | 遠隔ホストの rigtop が手元より古いとき、手元と同じバージョンに更新する（実行前に確認） |
| `a` | 警告: 全ホストの現在の警告と、発生・解消の履歴（再起動後も保持）。`↑` `↓` で現在の警告を選び、`z` を押すたびに 1時間 → 1日 → 解消まで → 解除 の順でスヌーズを切り替え。`PgUp` `PgDn` かホイールで履歴をスクロール、`a` か `Esc` で閉じる。未読の新しい警告数はタブバー、またはホスト1台時は CPU 欄の見出しに表示 |
| `g` | グラフの時間幅: 画面の幅に合わせる（1点が1回の計測）か、直近の 1分・5分・15分・1時間・6時間・24時間（1時間を超える分は1分ごとの平均） |
| `?` / `F1` | 今の画面で使えるキーの一覧（どのキーでも閉じる） |
| `q` | 終了 |
| マウス | プロセスをクリックで選択、列の見出しをクリックで並べ替え（もう一度で逆順）、ホイールでスクロール |

マウス操作が有効なため、多くの端末では Shift+ドラッグで文字を選択できます。

TUI は 24 ビット色（約1677万色）で表示します。macOS 26 より前のターミナル.app のように、対応していない端末で色が崩れるときは、`rigtop --colors 256` で起動するか、[設定](#設定)に `[tui] colors = "256"` と書くと、256 色で表示します。

複数のプロセスを合計したメモリは、共有しているメモリ（ライブラリなど）をプロセスごとに重ねて数えるので、実際に使っている量より大きくなります。プログラムごと・コンテナごとの合計と、ツリーで畳んだ行のどれも同じで、GUI も同様です。

### GUI

![rigtop-gui: 同じパネル構成のネイティブウィンドウ。滑らかなグラフとバーで、パネルの大きさと並びを変えられる。プロセスはツリー表示で、コンテナ列に libvirt の仮想マシン、ネットワークにインターフェースのアドレス](docs/images/rigtop-gui.png)

パネルの境界をドラッグすると大きさが、パネルの見出しをドラッグすると並びが変わります。プロセス表では次の操作に対応しています。

- 列の見出しをクリックすると並べ替えます。「tree」でツリー表示、「containers」でコンテナごとの使用量を出します（コンテナ名をクリックすると、そのプロセスだけに絞り込みます）
- ツリー表示では、名前の前の三角をクリックすると、その下のプロセスを合計した1行に畳めます。「fold all」で全体を畳みます。畳んだ行の右クリックの操作は、そのプロセス1つだけに効きます
- 「by program」で、同じ名前のプロセスをまとめた合計を出します（クリックすると、そのプロセスの一覧を開きます）
- ダブルクリック（または右クリック →「Details…」）で詳細を表示します。右クリックのメニューからは、一時停止・再開、優先度の変更、終了・強制終了ができます（一時停止と終了は実行前に確認します）
- 右クリック →「Notify when it exits」を選ぶと、そのプロセスが終わったときにデスクトップ通知を出し、警告の履歴に残します（遠隔ホストには rigtop 0.19 以降が必要）
- ネットワーク欄では、表示するインターフェースを一覧から選べます

文字の大きさは Ctrl + マウスホイール、Ctrl + `+` / `-` / `0`、または CPU パネル見出しの `A-` / `A+` ボタンで調整できます。拡大率、パネル配置、プロセス一覧の並べ替え・ツリー表示・各チェックボックスの状態は次回起動時に復元されます（プロセス一覧の設定は全ホスト共通）。

同じ見出しの「panels…」で各パネルの表示を切り替えられます（隠したパネルの場所には、ほかのパネルが広がります）。「reset layout」で最初の配置に戻ります。「graph」ボタンではグラフの時間幅（画面の幅に合わせる、または直近の 1分・5分・15分・1時間・6時間・24時間）を切り替えられ、これも次回の起動時に引き継がれます。

「alerts…」には、全ホストの今の警告がスヌーズのボタン（1時間・1日・解消するまで）付きで並び、その下に発生と解消の履歴が時刻付きで出ます（`~/.local/state/rigtop/` に保存するので、再起動しても残ります）。まだ見ていない警告があると、ボタンに件数が重大度の色で付きます。スヌーズした警告は、状態の点・カード・通知に出なくなります。TUI と `rigtop --watch` でも同じ扱いになり、期限が来ても続いていれば、あらためて知らせます。CPU コア下の「sensors…」（またはセンサー名のクリック）からは全温度・ファンを一覧するウィンドウが開き、表示名や非表示を[設定](#設定)ファイルの `[sensors]` に保存できます。

いずれかのホストに新しい警告（ドライブのエラー、RAID のデバイス欠落、SMART 異常、残り容量の少ないファイルシステム、失敗した systemd サービス）が出ると、GUI はデスクトップ通知を出します（最小化していても出ます）。起動時から出ている警告は通知しません。[設定](#設定)の `[notifications] level` で `"critical"`（既定）、`"warning"`（RAID の再同期、残り容量の減少、CPU・GPU・ドライブの高温も含む）、`"off"` を選べ、しきい値は `[alerts]` で変更できます。`rigtop-gui --test-notification` で、通知の見本と音（[ウィジェット](#ウィジェット)に設定した音のうち最初のもの。無ければ OS の通知音）を確認できます。

## ウィジェット

同じ画面で一緒に見たいものは、右端のウィジェット列に並べられます。オーバービューでもホスト詳細表示でも出ます（TUI は端末幅が120桁以上のとき）。表示・非表示は、GUI では「widgets」か「panels…」、TUI では `w`（または `v` の後に `w`）で切り替えます。TUI の状態は `[tui] show_widgets` に保存されます。ウィジェットは組み込みの時計か任意のコマンドで、コマンドは表示しているホスト上で数秒ごとに実行されます。

```toml
[[widgets]]
name = "Clock"
builtin = "clock"

[[widgets]]
name = "Rates"
command = "~/bin/rates.sh"   # sh -c で実行（Windows は cmd /C）
interval_secs = 60           # 既定 5
timeout_secs = 10            # 既定 10
```

コマンドは、テキスト（1行が1行）か、次の形の JSON を出力します。どの項目も省略できます。

```json
{"rows": [
  {"label": "5h", "value": "42% · resets 14:30", "gauge": 0.42, "level": "ok"},
  {"value": "rigtop", "heading": true},
  {"label": "busy", "value": "2 subagents", "level": "warn"}
]}
```

`gauge` は割合（0〜1）で、バーとして描きます。バーは右へ行くほど緑から赤に変わります。残量のように多いほうが良いものは、`"gauge_style": "level"` を付けると行の色だけで描きます。`level` は `normal`・`dim`・`ok`・`warn`・`bad` のいずれかで、値（見出しなら見出し）の色です。`label_level` はラベルの色です（省略すると灰色）。`"separator": true` の行は区切り線になります。`hint` はその行の補足で、GUI でポインターを載せると表示されます。実行に失敗したときは、前回の内容を残したまま、コマンドの stderr の最後の行を表示します。JSON の形が合わないとき（知らない `level` など）は、その理由を表示します。

ジョブが終わった、エージェントが返事を待っている、といった変化を知らせることもできます。コマンドは、見張っているものの今の状態を、行と一緒に毎回すべて出力します。前回との比較は rigtop が行います。

```json
{"rows": [],
 "watch": [
  {"id": "job-1", "state": "running"},
  {"id": "job-2", "state": "done", "notify": true, "title": "Backup", "text": "finished"}
]}
```

`"notify": true` の付いた状態に変わり、それが2回続けて報告されると知らせます（rigtop の起動時からその状態だったものは知らせません）。知らせ方はウィジェットごとに設定します。既定ではどれも無効です。

```toml
[[widgets]]
name = "Jobs"
command = "~/bin/jobs.py"
notify = true          # GUI はデスクトップ通知、TUI は端末の通知（OSC 9 に対応した端末のみ）
sound = true           # GUI は OS の通知音（"~/bell.wav" のようにファイルも指定可）、TUI は端末のベル
notify_min_secs = 60   # "notify" の付かない状態がこの秒数以上続いた後だけ知らせる
```

`"urgent": true` を付けたものは、`notify_min_secs` に関係なく知らせます。音のファイルは、Windows では WAV だけが使えます（パスは `/` で区切るか、シングルクォートで囲んでください）。macOS では `afplay`、Linux では `pw-play` か `paplay` で再生できる形式も使えます。再生できないときは OS の通知音を鳴らします。`rigtop-gui --test-notification` で試聴できます。

例: [`contrib/widgets/claude-code/`](contrib/widgets/claude-code/) は、Claude Code の利用枠・稼働中のセッション・サブエージェントを表示し、セッションが作業を終えたときや返事を待っているときに知らせます。[`contrib/widgets/codex/`](contrib/widgets/codex/)（試験的）は、Codex の利用枠を表示します。

## SSH による遠隔監視

監視対象のホストにも rigtop をインストールしたうえで、設定ファイルかコマンドラインでホストを指定します。

```toml
# ~/.config/rigtop/config.toml
[[hosts]]
name = "zefat"                 # ssh を省略すると、これが接続先にもなる

[[hosts]]
name = "nas"
ssh = "admin@nas.local"
command = "/usr/local/bin/rigtop --agent"
sections = ["storage", "cpu", "network"]   # このホストのオーバービューで先に出す項目
[hosts.alerts]                 # このホストだけのしきい値（書いた項目だけ [alerts] を上書き）
filesystem_warning_percent = 95
drive_warning_celsius = 55
```

```sh
rigtop                          # TUI: 設定ファイルのホストを表示
rigtop-gui --host hermon        # GUI: コマンドラインのホストも追加（複数指定可）
```

GUI では **hosts…**（タブの並び、またはローカルマシンのみを表示しているときは CPU パネルの見出し）から、ホストの追加・編集・削除と接続テストができます。変更は設定ファイルの `[[hosts]]` に書き込まれるので、TUI にも反映されます。ファイルのそれ以外の部分はそのまま残ります。

ホストが2台以上あると、全ホストを並べた**オーバービュー**から始まります。各ホスト（ローカルマシンを含む）の詳細表示はタブで切り替えます。各カードには要注意の項目（ストレージのエラー、SMART 異常、RAID の縮退、空き容量の少ないファイルシステム、高温の CPU・GPU・ドライブ）を先頭に出し、続けて CPU・GPU・メモリ・プロセス上位・ネットワーク・ストレージをカードに収まる分だけ表示します。さらに余白があれば詳細（CPU 名・GPU 名・ディスク I/O）、次に CPU と通信量のグラフを表示し、横に並んだカード同士は各欄の開始位置を揃えます。

プロセス一覧はカード幅いっぱいの表で、プログラム名の右に CPU・メモリと、GPU のあるホストでは GPU 使用率・VRAM を表示します。列は `[overview] process_columns` で選べ（`"cpu"`・`"memory"`・`"gpu"`・`"vram"` のほか `"disk"`・`"user"`・`"command"`）、カード幅に入る分だけ表示します。セクション順は `[overview] sections`（全体）、ホストごとの `sections`、GUI カードの「sections」メニューで変えられます。ローカルマシンのカードを表示するかどうかは `[overview] include_local`（GUI はチェックボックス、TUI は `l` キー）で切り替えます。カードは設定順に並びますが、`[overview] alerts_first = true`（GUI は「alerts first」）にすると要注意ホストを先頭へ並べます（接続不可または critical の警告があるホスト、次に warning のあるホスト。それ以外は元の順番のまま）。TUI では `Tab` と `0`〜`9` でオーバービューと各ホストを切り替えます。端末が小さくてカードが入らないときは、1ホスト1行の一覧になります。

![rigtop-gui で3台を並べたオーバービュー: GPU 2枚で学習中のワークステーション、バッテリー駆動のノート PC、代替処理済みセクタのあるドライブで赤く表示され、RAID の再同期・容量の逼迫・ZFS のプールも出ている、UPS につないだ NAS。右には時計と Claude Code のウィジェット](docs/images/rigtop-gui-overview.png)

rigtop は OS の `ssh`（Windows では標準の OpenSSH クライアント）で、各ホストの `rigtop --agent` を起動します。`~/.ssh/config`・鍵・`ProxyJump` はいつもどおり使えます。常駐プロセスもポート開放も不要で、エージェントは接続が切れると終了し、rigtop は自動で再接続します。つながらない間は、そのホストのカード・タブ・見出しに、途切れてからの時間と、途切れた時刻を表示します（`offline for 5m (since 14:03)`）。詳細表示していないホストからは、プロセスの上位だけを受け取ります。

- パスワードを聞かれない認証（鍵や ssh-agent）が必要です。ホスト鍵も登録済みである必要があるので、先に一度 `ssh <ホスト>` で接続してください。
- 非対話の SSH セッション（`ssh ホスト コマンド`）では、`~/.local/bin`（インストールスクリプトの配置先）や `~/.cargo/bin` に `PATH` が通っていないことがよくあります（zsh は `~/.zshenv` しか読まず、bash は多くの場合何も読みません）。そこで `rigtop` が見つからなければ、rigtop が自動で `~/.local/bin/rigtop --agent`、次に `~/.cargo/bin/rigtop --agent` を試します。それ以外の場所に置いた場合は、ホストの `command`（`--host` なら `--remote-command`）でコマンドを指定してください。
- Windows のホストには、OpenSSH サーバー（設定 → システム → オプション機能）が必要です。既定のシェルは cmd.exe のままにしてください（変えていなければ cmd.exe です）。Windows は SSH のセッションにシステムの `PATH` しか渡さず、Microsoft Store や Scoop が rigtop を置くユーザーの `PATH` は入りません。そこで `rigtop` が見つからなければ、rigtop が自動で Store 版（`%LOCALAPPDATA%\Microsoft\WindowsApps\rigtop.exe`）、次に Scoop 版（`%USERPROFILE%\scoop\shims\rigtop.exe`）を試します。Store 版は、その PC に誰もサインインしていなくても応答します。
- 遠隔のプロセスの終了は、SSH でログインしたユーザーの権限で行われます。
- 遠隔ホストの見出しには、通信の往復時間を表示します（`12ms`。5秒ごとに測り、500ms 以上は黄色）。回線が遅いのか、ホストが重いのかの見分けに使えます。ホスト側に rigtop 0.23 以降が必要です。
- 手元と異なるバージョンの rigtop がインストールされているホストは、見出しにそのバージョンを表示します（`agent 0.8.2`）。新しい項目は、そのホストの rigtop を更新すると表示されます。手元より古い場合は、TUI の `u` か GUI でその表示をクリックすると、手元と同じバージョンに更新できます（TUI のオーバービューでの `u`、または GUI のタブ行の「update agents (N)…」で該当ホストをまとめて更新）。確認後、SSH 経由でリリースのインストールスクリプトを実行してエージェントの rigtop を置き換え、再接続します（`curl` か `wget` のある Linux・macOS ホスト向け）。`cargo install` やパッケージマネージャーでインストールしたものは書き換えず、更新コマンドを案内します。Windows のホストは、Microsoft Store か Scoop で更新してください。

## 画面なしでの警告の通知（`rigtop --watch`）

`rigtop --watch` は、ローカルマシンと設定したホストを画面なしで監視し、警告が出たときと消えたときに、指定したコマンドを実行します。RAID の縮退、ドライブの異常、停電、ホストの停止に、rigtop を開いていなくても気づけます。警告の内容は環境変数でコマンドに渡します（`RIGTOP_HOST`、`RIGTOP_SEVERITY`、`RIGTOP_CHANGE` = `raised` / `cleared`、`RIGTOP_ALERT`、`[critical] nas: md0 (raid1) degraded` のような `RIGTOP_MESSAGE`）。[ntfy](https://ntfy.sh)・チャットの Webhook・メールなどに送れます。

```toml
[watch]
command = 'curl -s -d "$RIGTOP_MESSAGE" https://ntfy.sh/my-topic'
level = "critical"     # または "warning"
offline_after = "3m"   # この時間つながらないホストを critical の警告にする
processes = ["train.py", "rsync"]  # これらが終わったときにも知らせる（全ホスト）
```

`processes` には、終わったら知らせてほしいプログラムを、名前かコマンドラインに含まれるファイル名で書きます（`python3 jobs/train.py` なら `train.py`）。該当するプロセスを見つけると `zefat: watching train.py (pid 1234)` と出力し、終わると `level` に関係なくコマンドを実行します（`train.py (pid 1234) exited after 3h12m`、`RIGTOP_CHANGE` = `notice`）。遠隔のホストには rigtop 0.21 以降が必要です。

`rigtop --test-alert` で、見本の警告でコマンドを1回実行できます。変化は日時付きで標準出力に出します。`--watch` 専用の履歴にも残すので、再起動しても同じ警告は送り直しません。監視を始めた時点で既に出ている警告は送ります。systemd のユーザーサービスとして動かし続けるには:

```ini
# ~/.config/systemd/user/rigtop-watch.service
[Service]
ExecStart=%h/.local/bin/rigtop --watch
Restart=on-failure

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now rigtop-watch
loginctl enable-linger "$USER"            # ログアウト中も動かし続ける
journalctl --user -u rigtop-watch -f      # 検知した内容と送った内容
```

サービスからは ssh-agent を使えないので、遠隔のホストにはパスフレーズの無い鍵が必要です（または `SSH_AUTH_SOCK` でエージェントを指定します）。動かすのは1台だけにしてください。複数台で動かすと、同じ警告がそれぞれから届きます。

## Linux

ほとんどの項目は、追加のソフトも特別な権限もなしで表示できます（CPU、メモリ、プロセス、温度とファン（hwmon）、ネットワーク、ディスク、btrfs と md の RAID、ノート PC のバッテリー）。次の項目だけ、パッケージか権限が必要です。

| 項目 | 必要なもの | Debian / Ubuntu | Arch / CachyOS |
|---|---|---|---|
| NVIDIA の GPU | ドライバの NVML ライブラリ | NVIDIA のドライバに含まれる | `nvidia-utils` |
| AMD / Intel の GPU | 不要（sysfs から読む。プロセスごとの使用量はドライバの fdinfo から、自分のユーザーのプロセスの分）。Intel の全体の使用率は root 権限が無いと取れない | | |
| Wi-Fi の信号強度と速度 | `iw` | `sudo apt install iw` | `sudo pacman -S iw` |
| SMART | `smartmontools` とタイマー（[下記](#smart-と-btrfs-の-scrub-結果任意)） | `sudo apt install smartmontools` | `sudo pacman -S smartmontools` |
| CPU の消費電力 | RAPL の読み取り権限（下記） | | |

### 待ち受けポート

ポートを使っているプロセスを調べるには、絞り込みにコロンを付けて入力します。`:8080` と打つと、コマンドラインなどにその文字列を含むプロセスに加えて、8080 番で待ち受けているプロセスも表示します。プロセスの詳細には、そのプロセスの待ち受けポートがすべて出ます。更新は5秒ごとです。遠隔ホストには rigtop 0.40 以降が必要です。macOS と Windows にはまだ対応していません。

- root でない場合、Linux から分かるのは自分のプロセスのポートだけです。ほかのプロセスの詳細には、「なし」（none）ではなく「不明」（unknown）と出ます。絞り込みでは、ポートは使われているがプロセスは分からない、と表示します。プロセスは `sudo ss -ltnup` で調べられます
- 多くのコンテナのように、独自のネットワークを持つプロセスも「不明」になり、そのポートは絞り込みで見つかりません。コンテナがホスト側に公開したポートは、たいてい Docker や Podman のプロセスのものです
- UDP には待ち受けの状態が無いため、`ss -lu` と同じく、ポートを割り当て済みで、特定の相手に接続していないソケットをすべて出します。応答を待つブラウザなどのクライアントも含みます

### CPU の消費電力（RAPL）

Linux 5.10 以降、CPU の消費エネルギーのカウンター（`/sys/class/powercap/intel-rapl:*/energy_uj`。AMD でもこの名前）は root しか読めません。消費電力の細かい変化から、処理中の秘密の情報を推測される恐れがあるためです（[PLATYPUS](https://platypusattack.com/)、CVE-2020-8694）。udev のルールで管理者グループに読み取りを許可できます。`ADMIN_GROUP` は Debian/Ubuntu なら `sudo`、Arch なら `wheel` に置き換えてください。

```sh
echo 'SUBSYSTEM=="powercap", KERNEL=="intel-rapl:*", RUN+="/usr/bin/chgrp ADMIN_GROUP /sys%p/energy_uj", RUN+="/usr/bin/chmod g+r /sys%p/energy_uj"' \
  | sudo tee /etc/udev/rules.d/90-rigtop-rapl.rules
sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=powercap
```

設定しない場合、AMD のノート PC では代わりに APU の SoC 全体の消費電力（`SoC`）を表示し、それ以外のマシンでは `--` になります。

## Windows

`rigtop` と `rigtop-gui` は Windows でも動きます（[インストール](#インストール)を参照）。最新の `main` をビルドしたものも [CI の実行結果](https://github.com/akivajp/rigtop/actions/workflows/ci.yml) に添付しています（成果物 `rigtop-windows-x86_64`）。

Linux との違い:

- `rigtop` は [Windows Terminal](https://aka.ms/terminal)（Windows 11 の既定）で動かしてください。以前からあるコンソールのウィンドウを日本語のフォントで使うと、罫線や記号が全角の幅で描かれ、画面が崩れます。
- CPU 使用率、メモリ、プロセス、ネットワーク（リンク速度を含む）、ドライブの容量とドライブごとの I/O、NVIDIA の GPU（ドライバ付属の `nvml.dll` 経由）は、追加のソフトなしで表示できます。
- 温度・ファン・CPU の消費電力・ドライブの健康状態（摩耗・予備領域・温度）は、Windows に標準で入っていないハードウェア用のドライバが必要です。[LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) が動いていればそこから読み取ります（下記）。動いていなければ Windows 自身が出す値だけを表示するので、多くの環境では何も出ません。ドライブはディスクの管理と同じ番号で `disk0`、`disk1`… と表示します。
- ロードアベレージとディスクの使用率（busy %）はありません。
- Arm 版 Windows（Microsoft Store・Scoop・`aarch64-pc-windows-msvc` の zip にネイティブのビルドがあります）: GitHub の Arm のランナーでビルドとテストをしていますが、実機での動作は未確認です。Arm の PC の GPU は表示されません（GPU の値は NVIDIA のライブラリから読むため）。LibreHardwareMonitor が Arm のプロセッサーから読めるセンサーも少ない可能性があります。
- Windows にはシグナルがありません。「強制終了」（`K`）はプロセスを即座に終了し、「終了」（`k`）はタスクマネージャーの「タスクの終了」と同じくプロセスのウィンドウに閉じる要求を送ります。ウィンドウの無いプロセス（コンソールのプログラムやサービス）では、その旨を表示します。

![Windows の rigtop-gui: LibreHardwareMonitor 経由の CPU 温度・ファン・CPU 消費電力、NVIDIA の GPU、ドライブ、ネットワーク](docs/images/rigtop-gui-windows.png)

### LibreHardwareMonitor で温度・ファン・CPU の消費電力を表示する

`rigtop-gui` では、CPU パネルの案内の横にある **set up…** が下の手順 1〜3 を代行します。必要なら winget で LibreHardwareMonitor をインストールし、Web サーバーをこの PC からだけ接続できる形（127.0.0.1）で有効にして起動します（Microsoft Store 版は、代わりにこの手順を表示します）。手作業で行う場合:

1. CPU のセンサーに必要な PawnIO ドライバと一緒にインストールします（ドライバのインストールで管理者の承認を求められます）。
   ```powershell
   winget install LibreHardwareMonitor.LibreHardwareMonitor
   ```
   （または [リリース](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases) から `LibreHardwareMonitor.zip` を入手し、ファイルのプロパティでブロックを解除してから展開します。）
2. 新しく開いた端末で `LibreHardwareMonitor` を実行し（展開した場合は `LibreHardwareMonitor.exe`）、管理者としての実行を許可します。
3. **Options → Remote Web Server → Run** を有効にします（ポート 8085）。rigtop は `http://127.0.0.1:8085/data.json` を読み、10秒以内に値を表示し始めます。それまでは CPU パネルに案内が出ます。
4. 必要なら **Options → Run On Windows Startup** と **Start Minimized** も有効にします。

Web サーバーの認証は無効のままにしてください。Windows ファイアウォールで塞がない限り、このポートには他のマシンからも接続できます。アドレスやポートを変えた場合は[設定](#設定)の `[lhm] url` で指定し、`url = ""` で読み取りを止められます。NVIDIA の GPU は LibreHardwareMonitor ではなく、従来どおりドライバから読みます。

## SMART と btrfs の scrub 結果（任意）

SMART と btrfs の scrub 結果は root しか読めません。rigtop 自身は root で動かさず、デバイスの権限も緩めません。代わりに root の systemd タイマーが10分ごとに集めて `/var/lib/rigtop/` の下に誰でも読めるファイルとして置き、rigtop はそれを読みます。

- `smart/<デバイス名>.json`: 全ドライブの `smartctl -j -a` の結果（スリープ中のディスクは起こさない）
- `btrfs/scrub.status.<fsid>`: btrfs-progs の scrub 状態ファイルの写し。全データを最後に検査した時刻として表示する

```sh
sudo apt install smartmontools   # Arch 系: sudo pacman -S smartmontools
sudo "$(command -v rigtop)" --install-collector
```

`--install-collector` はスクリプトと systemd のユニット（[`contrib/collect/`](contrib/collect/) のファイル）を配置し、タイマーを有効にして、その場で1回収集します。`--uninstall-collector` で、これらと集めたファイルを削除します。`sudo` は通常 `~/.cargo/bin` を探さないので、フルパスで実行してください。リポジトリを clone している場合は、手作業でも同じことができます。

```sh
sudo install -m 755 contrib/collect/rigtop-collect /usr/local/libexec/
sudo install -m 644 contrib/collect/rigtop-collect.service contrib/collect/rigtop-collect.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now rigtop-collect.timer
```

SMART のファイルにはドライブのシリアル番号が含まれます。

## UPS（Network UPS Tools）

UPS を [Network UPS Tools](https://networkupstools.org)（NUT）で管理しているマシンでは、rigtop が NUT の `upsd` の既定のアドレス（`127.0.0.1:3493`）から UPS の状態を読みます（root 権限も、ほかのソフトも不要です）。CPU パネルの CPU・GPU の消費電力の隣に、バッテリー残量と接続機器の消費電力を表示します（`UPS 100% 73W`）。GUI ではマウスを乗せると、機種・バッテリーの推定駆動時間・負荷・入力電圧も確認できます。停電は警告になります。バッテリー運転と、その間の残量低下は critical（`UPS: on battery (72%)`）、バッテリー交換・過負荷・値が読めないことは warning です。`rigtop --watch` でも通知できます。

UPS を別のマシンに接続している場合（NUT のクライアント）は、[設定](#設定)の `[ups] address = "nas:3493"` でそのホストを指定し、接続先の `upsd` がネットワーク越しに待ち受けるようにします（`upsd.conf` の `LISTEN`。既定ではローカルホストからの接続のみ受け付けます）。`address = ""` で無効化できます。遠隔ホストには rigtop 0.30 以降が必要です。

## 設定

設定ファイルは `~/.config/rigtop/config.toml` です（Windows は `%APPDATA%\rigtop\config.toml`、Microsoft Store 版は `%LOCALAPPDATA%\Packages\C2B504BA.rigtop_1raghr5p0ryyw\LocalState\config.toml`）。GUI の「config…」で既定のアプリで開くか、フォルダーを表示できます（Windows で `.toml` を開くアプリが無ければメモ帳で開きます）。`rigtop --edit-config` は `$VISUAL` か `$EDITOR` で開き、閉じた後に書き間違いが無いか検査します。どちらも、ファイルが無ければ全項目を既定値でコメントアウトしたひな形を作ってから開きます。どの項目も省略できます。rigtop の起動中に書き換えても、1秒ほどで反映されます。`[[hosts]]` に足したホストにはつなぎ、消したホストからは切断します（残ったホストの履歴はそのまま）。ウィジェットは作り直します。ファイルが読めないときは、読めるようになるまでその旨を表示し、今の設定のまま動きます。`[[hosts]]` は「[SSH による遠隔監視](#ssh-による遠隔監視)」、`[[widgets]]` は「[ウィジェット](#ウィジェット)」で説明しています。

```toml
[sampling]
# 全ホストの計測の間隔（"500ms"・"2s" など）。--interval-ms を付けるとそちらを使い、
# TUI の `+`・`-` で変えた間隔は終了するまで有効
interval = "1s"

[overview]
# ホストのカードに出す項目（大事な順）と、プロセス一覧の列（"disk"・"user"・"command" も選べる）
sections = ["cpu", "gpu", "memory", "processes", "network", "storage"]
process_columns = ["cpu", "memory", "gpu", "vram"]
processes = 10          # カードに出すプロセスの数
include_local = true    # ローカルマシンのカードも出す
alerts_first = false    # true なら要注意のホストを先頭に並べる

[sensors]
# センサーの各系統の表示名。キーは rigtop が表示する系統のキー
labels = { "nct6686:nct6683.2592/fan1" = "CPU ファン" }
# 隠す系統（未接続で -40 ℃ と出るサーミスタなど）
hidden = ["nct6686:nct6683.2592/temp4"]

[smart]
dir = "/var/lib/rigtop/smart"

[btrfs]
scrub_dir = "/var/lib/rigtop/btrfs"

[alerts]
# 警告にする値（0 でその警告を出さない）
filesystem_warning_percent = 90
filesystem_critical_percent = 97
filesystem_full_warning_hours = 24  # 直近30分の増え方でこの時間内に満杯になりそうなら警告
cpu_warning_celsius = 96    # CPU の最も高い温度
gpu_warning_celsius = 85
gpu_memory_warning_celsius = 100  # VRAM の温度（GDDR6X は 110°C で速度を落とす）
drive_warning_celsius = 70  # SMART か NVMe のセンサー
network_errors_warning = 1  # 直近1時間のネットワークインターフェースのエラー数（Linux）。ケーブル・ポート・トランシーバーの不良
memory_warning_percent = 90 # 使用中のメモリ（キャッシュと、ZFS の ARC のうち手放せる分を除く）
swap_warning_percent = 0    # 使用中のスワップ（例: 80）。埋まっているだけでは遅くならないので既定は無効
memory_ecc_corrected_warning = 1  # 起動後に訂正された ECC エラーの数（Linux の EDAC）。訂正できなかったものは常に critical
gpu_memory_warning_percent = 0  # VRAM。PyTorch や JAX などは先に大半を確保するので既定は無効
memory_pressure_warning_percent = 10  # 直近1分でメモリ待ちのタスクがいた時間の割合（Linux）
io_pressure_warning_percent = 30      # 直近1分で全タスクが I/O 待ちだった時間の割合（Linux）
ignored_units = []          # 失敗していても警告しない systemd のユニット（例: ["foo.service"]）

[notifications]
# rigtop-gui: 新しい警告のデスクトップ通知（"critical"・"warning"・"off"）
level = "critical"

[updates]
# github.com で新しいリリースを確認する（起動時と interval ごと。
# "30m"・"6h"・"1d"・"1h30m" のように書く。最短1分）
check = true
interval = "1h"
notify = true   # rigtop-gui: 新しいリリースのデスクトップ通知

[watch]
# rigtop --watch: いずれかのホストで警告が出たり消えたりしたときに実行するコマンド
command = ""           # 例: 'curl -s -d "$RIGTOP_MESSAGE" https://ntfy.sh/my-topic'
level = "critical"     # または "warning"（"off" なら実行しない）
cleared = true         # 警告が消えたときも実行する
interval = "10s"       # 各ホストの計測の間隔
offline_after = "3m"   # この時間つながらないホストを critical の警告にする（"0s" で無効）
timeout = "30s"        # これより長くかかった実行は止める
processes = []         # 終わったら知らせるプログラム。例: ["train.py"]

[appearance]
palette = "default"  # "colorblind" にすると、状態やメーターの色を緑・黄・赤から青・黄・赤に変える（色覚の違いに配慮した配色）

[tui]
# ホストの画面で表示しない欄（`v` でも切り替えられる）
hidden_panels = []   # 例: ["gpu", "network"]
show_widgets = true  # ウィジェットの列（`w`）
colors = "truecolor" # 24 ビット色に対応しない端末では "256"（--colors の指定が優先）
# プロセス一覧の状態（キー操作に合わせて rigtop が書き込む）: 並べ替えの列（"pid"・"name"・
# "threads"・"user"・"container"・"memory"・"cpu"・"disk"・"gpu"・"vram"）、
# ツリー表示（`e`）、カーネルスレッド（`t`）、コンテナごとの集計（`C`）、
# 名前ごとの合計（`G`）
sort = "cpu"
tree = false
kernel_threads = false
containers = false
groups = false

[network]
# net 欄にインターフェースのアドレスを出す（IPv4、次に IPv6 の先頭1つ。GUI は
# マウスを乗せると全部）。TUI の `i`、GUI の「IP」でその場で隠せる。
show_addresses = true
# 各ホストのグローバル IPv4 アドレスも、そのホストから外部のサービス（呼び出し元の
# アドレスを返すもの）に問い合わせて出す。外部に接続するので既定はオフ（プライバシーの節を参照）。
public_ip = false
public_ip_url = "https://api.ipify.org"
public_ip_interval = "30m"

[gpu]
# 外付けの GPU もあるホストでの内蔵 GPU の表示: "compact"（ホストの画面では
# 1行、オーバービューのカードには出さない）、"hide"（出さない）、"full"（全部出す）。
# 内蔵 GPU しか無いホストでは、常に全部出す。
integrated = "compact"
# GeForce の VRAM とホットスポットの温度は NvAPI から読む（NVIDIA が公開して
# いない読み取り専用の問い合わせ）。false で使わない。
nvapi = true

[lhm]
# Windows: LibreHardwareMonitor の Web サーバー（"" で無効）
url = "http://127.0.0.1:8085/data.json"

[ups]
# Network UPS Tools の upsd（"" で無効。ポートを省くと 3493）
address = "127.0.0.1:3493"
```

## コード署名ポリシー（Code signing policy）

Windows 版のリリースのコード署名を、[SignPath Foundation](https://signpath.org) に申請しています。承認されるまで、リリースは署名なしです。承認後の表記: Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- **署名するもの**: Windows 版のアーカイブに入る `rigtop.exe` と `rigtop-gui.exe`。タグを付けたソースから、GitHub Actions（[`release.yml`](.github/workflows/release.yml)）でビルドしたものだけです。他の場所でビルドしたものは署名せず、署名の依頼は毎回手作業で承認します。
- **担当**: 作成（author）・レビュー（reviewer）・承認（approver）とも [Akiva Miura (@akivajp)](https://github.com/akivajp)。他の方からの変更はプルリクエストで受け、レビューしてから取り込みます。

### プライバシー

rigtop は利用状況などの情報を集めません。接続先は次のものだけです。

- 遠隔監視に指定したホスト（OS の `ssh` を使います）
- この PC の LibreHardwareMonitor（Windows、`[lhm] url`）
- UPS の状態を知るための、`[ups] address` の Network UPS Tools の upsd（既定はローカルホスト）
- 新しいリリースの有無を調べるための github.com（起動時と1時間ごと）。最新のリリースがどれかを問い合わせるだけで、手元の情報は送りません。[設定](#設定)の `[updates] check = false` で止められます。更新を選んだときは、github.com からリリースをダウンロードします。Microsoft Store 版はどちらも行いません（更新は Store が配ります）。
- `[network] public_ip` を有効にしたときだけ（既定はオフ）: グローバル IP を知るための `public_ip_url` のサービス（既定は api.ipify.org）。監視している各ホストから30分ごとに問い合わせます。通常の Web の通信と同じく、そのサービスにはホストのアドレスが見えます。

ウィジェットは、設定したコマンドを実行します。遠隔ホストの rigtop を更新するとき（指示したときだけ）は、そのホストが github.com からリリースをダウンロードします。

プロセスのコマンドラインは、秘密の情報を伏せて表示します。キー・トークン・パスワードらしい名前のオプションや変数の値（`--api-key`、`HF_TOKEN=`）、URL のパスワードとトークン（`?token=`）、JSON の引数の中の同じような名前の値、認証のヘッダーは `[redacted]` になります。監視しているホストは、SSH でプロセスの一覧を送る前に伏せます。名前から判断するので、変わった名前で渡した秘密はそのまま出ます。

## ライセンス

[Apache License 2.0](LICENSE-APACHE) と [MIT License](LICENSE-MIT) のどちらかを選んで利用できます。
