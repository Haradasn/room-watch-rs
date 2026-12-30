# roomwatch

Webカメラの前で**何かが動くまで待ち、その瞬間の画像を1枚だけ保存して、結果を1行の JSON で返す**コマンドです。Rust の1ファイルのプログラムで、Python も OpenCV も要りません。

AIエージェント向けスキル [room-watch](https://github.com/Haradasn/room-watch) の `scripts/watch.py`（Python + OpenCV）を書き直したものです。エージェントは動いた時だけ画像を見ればよくなり、映像を送り続けずに済みます。

> 見守りの補助です。ベビーモニターや防犯・安全のための機器の代わりにはなりません。カメラに映る人には、事前に知らせてから使ってください。

```console
$ roomwatch --timeout 60
{"event":"motion","frame":"/tmp/roomwatch-6DFYYT.jpg","ratio":0.0116,"where":"middle-left","dark":false,"waited_s":4.3}
```

- **ネットを使いません。** カメラを読み、JPEG を1枚書くだけです。
- **残すのは1枚だけです。** 本人だけが読める一時ファイルに保存します。見終わったら `--delete` で消してください（このコマンドが作ったファイル以外は消せません）。
- **固まりません。** カメラや映像が途中で止まっても、`--timeout` で必ず戻ります。

## インストール

[Rust](https://rustup.rs) 1.88 以上が必要です。

```sh
git clone https://github.com/Haradasn/room-watch-rs
cd room-watch-rs
cargo install --path .
```

Linux ではビルド時に `libclang-dev` も必要です。Mac では、最初にカメラを開くときにターミナルへの許可を求められます。

> iPhone を連係カメラとして使える Mac では、`AVCaptureDeviceTypeExternal is deprecated for Continuity Cameras` という警告が macOS から出ることがあります。動作に影響はなく、標準エラーに出るだけなので、標準出力の JSON はそのまま読めます。消したいときは `2>/dev/null` を付けてください。

## 使い方

```sh
roomwatch                     # 動くまで待つ（最長9分）
roomwatch --list              # つながっているカメラの番号と名前
roomwatch --snapshot          # すぐに1枚撮る（カメラの向きの確認）
roomwatch --delete PATH       # 保存した画像を消す
roomwatch --help              # すべての設定
```

| 設定 | 既定 | 意味 |
| --- | --- | --- |
| `--camera` | 0 | カメラの番号 |
| `--timeout` | 540 | あきらめるまでの秒数（最長 3600） |
| `--threshold` | 0.005 | 画面のどれだけが変わったら「動いた」とみなすか |
| `--confirm` | 2 | 何回続けて変わったら「動いた」とみなすか |
| `--cooldown` | 0 | 始めてから動きを無視する秒数 |
| `--rotate` | 0 | 画像の回転（90 / 180 / 270） |

返る `event` は `motion`、`timeout`、`snapshot`、`cameras`、`deleted`、`ended`（映像が終わった）、`error` のどれかです。`error` のときだけ終了コードが 1 になります（設定の書き間違いは 2）。

### 映像を流し込む

カメラの代わりに MJPEG の映像も読めます。Raspberry Pi 専用カメラは、この方法で使う想定です。

```sh
rpicam-vid -t 0 --codec mjpeg --framerate 7 -o - | roomwatch --input -
```

この場合は届いたコマを全部比べるので、送る側でコマ数を落としてください。1秒30コマだと、隣どうしの差が小さすぎて、ゆっくりした動きを見逃します。

## 動作の確認状況

| 環境 | 状況 |
| --- | --- |
| 映像の流し込み（Linux） | 確認済み |
| Mac の内蔵カメラ | 確認済み（一覧の表示と動きの検知） |
| iPhone を Mac のカメラにする場合（連係カメラ） | 一覧に出るところまで確認。撮影は未確認 |
| Linux / Windows のWebカメラ | コンパイルのみ確認。実機は未確認 |
| Raspberry Pi | 未確認 |

## しくみ

```mermaid
graph LR
  A[カメラ / 映像<br>別スレッド] -->|最近の1コマだけ| B[白黒・縮小・ぼかし]
  B --> C[前のコマと比べる]
  C -->|続けて変化| D[1枚保存して JSON を出す]
  C -->|変化なし| B
```

- **読み取りは別スレッド:** カメラの読み取りは永久に止まることがあります。待つ側は期限つきで受け取るので、必ず時間どおりに終わります。
- **ためない:** 処理が追いつかないコマは捨てます。古い画像を「今」として見ることを防ぐためです。
- **比べる相手は直前のコマ:** 日が暮れるようなゆっくりした明るさの変化には反応しません。
- **Mac は AVFoundation を直接呼ぶ:** 色の形式の変換を OS に任せられ、カメラごとの違いを扱わずに済みます（`src/source/avfoundation.rs`）。Linux と Windows は [nokhwa](https://crates.io/crates/nokhwa) を使います。

| ファイル | 役割 |
| --- | --- |
| `src/detect.rs` | コマどうしの比較（カメラにも画像形式にも依存しない） |
| `src/source.rs`、`src/source/` | コマの入力（MJPEG、Mac、Linux / Windows） |
| `src/watch.rs` | 期限・確認回数・待ち時間の管理 |
| `src/shot.rs` | 画像の保存と、安全な削除 |

## Python 版との比較

同じ映像（1280x720、150コマ、作り物）を両方に通した結果です。

| | Python + OpenCV | roomwatch |
| --- | --- | --- |
| 動きありと判定したコマ | 87 | 87（すべて同じコマ、同じ位置） |
| CPU 時間 | 約3.1秒 | 約1.4秒 |
| 入れるものの大きさ | 約350MB（OpenCV と NumPy、Linux） | 約1.7MB |

`cargo build --release --examples` のあと、`python compare/compare.py watch.py 映像.mjpeg` で手元の映像でも比べられます（`opencv-python` が必要）。

## 開発

```sh
cargo test                          # カメラなしで動きます
cargo test --no-default-features    # カメラ部分を外してビルドする場合
cargo clippy --all-targets -- -D warnings
```

## ライセンス

[MIT](LICENSE)
