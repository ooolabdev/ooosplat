<p align="center">
  <img src="assets/readme-logo.svg" alt="OOOSplat のロゴ" width="180">
</p>

<h1 align="center">OOOSplat</h1>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue?style=flat" alt="License: Apache-2.0"></a>
  <a href="https://github.com/ooolabdev/ooosplat/tree/main"><img src="https://img.shields.io/badge/version-v0.9.3-blue?style=flat" alt="Version: v0.9.3"></a>
  <a href="#システム要件"><img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-blue?style=flat" alt="Platforms: Windows, Linux, macOS"></a>
</p>

<p align="center">
  <a href="https://github.com/ooolabdev/ooosplat/releases/latest"><strong>ダウンロード</strong></a> | <a href="README.md">中文</a> | <a href="README_EN.md">English</a> | <a href="README_JA.md">日本語</a>
</p>

<p align="center">
  <a href="https://trendshift.io/repositories/177239?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-177239" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/177239" alt="ooolabdev%2Fooosplat | Trendshift" width="250" height="55"/></a>
</p>

OOOSplat は、通常の動画やパノラマ動画、画像シーケンスを 3D Gaussian Splatting のプロジェクトに変換するローカルのデスクトップアプリケーションです。素材、プロジェクトのディレクトリ、品質プリセットを選ぶだけで、生成、プレビュー、編集、書き出しまで行えます。

Windows と Apple Silicon 向けの macOS Alpha では、FFmpeg、FFprobe、COLMAP、Brush がアプリケーションに同梱されています。Linux のサポートは、引き続き Ubuntu 24.04 LTS x86_64 の Alpha に限られます。生成のすべての段階はユーザー自身の CPU と GPU で動作し、入力素材、プロジェクトのデータ、モデル、ログを、クラウドの再構成サービスや学習サービスにアップロードする必要はありません。

予定している作業については [OOOSplat のロードマップ](ROADMAP_EN.md)を参照してください。

> **0.9.3** では、エージェントによる操作、AI マスク、カスタム品質設定を追加しました。同じプロジェクトで再学習し、以前のモデルもプレビューできます。
>
> このページでは 0.9.3 開発版について説明します。公開済みのインストーラーと対応プラットフォームは [Releases](https://github.com/ooolabdev/ooosplat/releases) を参照してください。

## OOOSplat を選ぶ理由

- **ワンクリックで Gaussian を生成**：入力の動画または画像シーケンスのフォルダー、プロジェクトのディレクトリ、品質プリセットを選びます。あとは OOOSplat が、画像の準備、COLMAP によるカメラの再構成、Brush による学習、`final.ply` の公開までを実行するので、エンジンの手動設定やコマンドラインでの手順の組み立ては必要ありません。
- **オプションのエンジン（開発版）**：設定のコンポーネント管理でハードウェアの対応状況を確認してください。「Download from Quark Drive」をクリックし、必要なエンジンと初回のみ `gpu-runtime.ooc` を同じフォルダーにダウンロードして、そのフォルダーを選んで個別または一括でインポートします。解凍や Python の設定は不要です。「カスタム」で FlashSfM、VGGT-μ、InstantGS を選択できます。切り抜きと物体検出には `sam.ooc` と `dino.ooc` を個別にインポートするか、アプリからダウンロードできます。どちらも GPU ランタイムは不要です。既定の生成には追加のパッケージは不要です。[動作条件と使い方（中国語）](docs/optional-engines.md)
- **カスタム設定と工程の再利用**：写真は複数選択できます。複数のフォルダーや動画を組み合わせる場合は、画面サイズが一致し、カメラと焦点距離の一致を確認できる必要があります。透過素材、マスク、パノラマにはプリセットを使用してください。再利用できるフレーム抽出、再構築、学習の各行にポインターを合わせると、次の実行条件を設定できます。ダイアログを開くだけでは履歴は追加されません。以前のモデルは読み取り専用でプレビューできます。
- **簡単に始められる**：Gaussian Splatting の専門的な設定を理解している必要はありません。OOOSplat がデバイスの性能、素材の種類、解像度に応じて、適切なフレーム抽出、再構成、学習のパラメーターを自動で設定します。画面の案内に従って素材、プロジェクトのディレクトリ、品質プリセットを選ぶだけで生成を開始できます。
- **AI エージェント向けの設計**：AI エージェントから直接操作でき、素材の確認、ユーザーへの確認、生成の開始や続行、進捗の確認、保存済みモデルの書き出しに対応しています。デスクトップ UI と同じ生成処理を利用でき、画面操作を自動化する必要はありません。
- **クロスプラットフォーム対応**：Windows に対応し、Apple Silicon 向け macOS Alpha と Ubuntu 24.04 x86_64 Alpha も提供しています。OS とプロセッサーの具体的な要件は、下記の互換性のセクションを参照してください。
- **計算処理はすべてローカル**：再構成と学習は、リモートの計算サービスを使わずにユーザー自身のマシン上で動きます。COLMAP は、互換性のあるローカルの NVIDIA GPU があれば自動的にそれを使い、なければ CPU にフォールバックするので、処理とデータの両方をユーザーの管理下に置けます。

## デモ動画

https://github.com/user-attachments/assets/5b9e8cef-4c71-4bfa-ba23-641fcdd37659

## インターフェースのプレビュー

### タスクの作成と管理

![OOOSplat のタスク作成とプロジェクト一覧のワークスペース](assets/screenshots/task-workspace.png)

### Gaussian Splat のプレビューと調整

![OOOSplat の Gaussian Splat のプレビューと変形のワークスペース](assets/screenshots/gaussian-preview.png)

## 主な機能

- **統一された素材入力**：複数の MP4/MOV の動画、画像フォルダー、JPG/JPEG/PNG の画像セットを、選択またはドラッグ＆ドロップで追加できます。1 つの入力欄で素材ごとに検出、種類の確認、削除を行い、つながりのある 1 つのシーンを再構成します。通常画像セットでは、ピクセル寸法が一致する横向き／縦向き画像を混在でき、向きごとに独立したカメラグループを使用します。
- **パノラマ素材**：つなぎ合わせ済みの単眼の、完全な 360°×180°、2:1 の ERP の MP4 と画像フォルダーに対応します。素材の種類は自動で判別され、判別しきれない入力はその場で選択を求めます。
- **画像の順序の確認**：100 枚を超える画像セットごとに、入力欄の中で撮影順を確認します。順序のあるセットにはシーケンシャルマッチングを使い、順序のないセットと 100 枚以下のセットには総当たりのマッチングを使います。
- **画像枚数の確認**：画像は 1 枚ずつ追加できます。画像のみの新規生成には合計 2 枚以上が必要で、30 枚未満の場合は確認を 1 回表示します。動画を含む生成や再撮影には、この枚数制限を適用しません。
- **画像の GPS**：埋め込まれた位置のメタデータを検出し、検証済みの Windows x64 の経路でマッチングと再構成を補助します。信頼できる観測があれば、推定した北の向きとメートル単位の推定スケールが得られます。そうでなければ元のワークフローを使います。[範囲と検証](docs/IMAGE_GPS.md)
- **外部モデルの取り込み**：Completed グループから、標準／圧縮 PLY、SOG、SPZ、SPLAT、KSPLAT を取り込み、プレビュー、編集、書き出しに使えます。新しく取り込むモデルには、付属の COLMAP のデータを関連付けません。外部のファイルは読み取り専用のままです。
- **4 つの品質設定**から選べます。3 つのプリセット Fast、Balanced、Detailed では、再構成の最適化とフレーム補完が標準で有効になり、動画はそれぞれ 6、8、12 FPS で抽出されます。Custom ではカメラの再構成とモデルの学習を個別に設定できます。「More settings」で動画ごとにフレームレートを調整できます。手動で変更した動画では Bridge の追加フレームは最大 20% までです。通常・パノラマ・混在素材は、有効ピクセル数と再構成のトラックに基づいて点数の上限を計算します。Detailed は元の学習解像度を保ちます。
- **自動リトライ**：デフォルトで有効です。条件を満たす場合、GPU のメモリ不足時に点数を減らして 1 回再試行したり、再撮影の処理プランを切り替えたりできます。オフにしても対応版 Brush の低 VRAM モードは有効です。完了タスクの詳細には実際のリトライが表示されます。
- **深度・法線による補助（ベータ）**：デフォルトはオフで、必要に応じて有効にできます。同梱の MoGe-2 モデルと推論ランタイムで形状の再現と浮遊点の低減を補助します。追加のダウンロードは不要ですが、生成に時間がかかることがあります。起動時や GPU 切り替え時は、補助機能の対応状況を推定するだけです。スイッチをオンにしてもモデルは実行しません。補助を有効にして生成を開始すると、Windows と Ubuntu 24.04 x86_64 では推論と幾何計算を個別に検証します。検証に通った処理には WebGPU を使い、それ以外は CPU が利用できれば CPU で実行します。macOS の補助処理は引き続き CPU を使います。補助処理で回復可能なエラーが発生した場合は通常の生成に戻り、結果で通知します。前景マスクで人物などを除外した場合、見えている領域ではすべての補助機能を使えます。背景を切り抜いた場合や素材のアルファを背景に使う場合は、面の向きだけを補助し、浮遊点は除去しません。[利用条件](docs/GENERATION_POLICY.md)
- **プレビューでの浮遊点除去**：除去判定データのあるプロジェクトでは、スライダーの値を上げるほど多くの点が非表示になります。強すぎると本来の細部まで消えることがあります。0 に戻すと自動除去だけがオフになり、手動で削除した点には影響しません。
- **透明な素材**：透明な MOV と PNG は元の色とアルファを保持します。通常の透明画像では、SfM 用にアルファを乗算した RGB 画像とグレースケールのマスクを別に生成し、学習には元の RGBA 画像を使います。
- **前景・背景マスク**：素材ごとの詳細で、ファイル、フォルダー、または素材のアルファチャンネルをそれぞれのマスクに指定できます。両方のマスクを併用することも可能です。背景マスクで覆った領域は透明として扱い、前景マスクで覆った領域は透明化を求めずに学習から除外します。外部のグレースケールマスクは黒が除外領域、白が保持領域です。素材自体のアルファチャンネルは初期設定で背景マスクに使われ、変更できます。
- **GPU の選択**：生成前に Hardware セクションで使用する GPU を選び、再構成の高速化と補助計算の利用可否を確認できます。既定のデバイスが未保存のときは推奨 GPU が選ばれ、Settings で既定の GPU を保存できます。
- **マルチタスクのワークスペース**：複数の下書きを残し、並べ替え、次のタスクを自動で実行できます。同時に実行される生成タスクは 1 つだけです。失敗、キャンセル、中断したタスクは、いずれも Continue generation で有効な結果を再利用し、保存済みの方針、実際の処理経路、消費済みの自動対処回数を維持します。再学習が必要な場合は現在のルールで点数の上限を再計算します。明示的に続行すると自動実行のキューはオフになり、そのタスクだけを実行します。
- **再撮影**：元のモデルの状態と、通常の素材ごとの撮影設定についての質問に答えます。複数の素材、異なるサイズ、通常と完全な ERP の混在に対応します。元プロジェクトの固定したスナップショットを共通の生成ワークフローで使い、独立した派生プロジェクトで通常の完全な学習レシピを実行します。
- **プレビューと編集**：WebGPU/WebGL2、移動の軸、回転のリング、切り抜き、削除、反転、元に戻す、やり直しに対応します。静止したビューでは再描画を止め、操作中は最大 60 FPS で動きます。マウスで向きを変えながら、WASD で 0.1×〜5.0× の速度で移動したり、最初の学習ビューに戻ったりできます。W/S は視線方向、A/D は水平方向に移動します。 信頼できる学習カメラがあるプロジェクトは、その最初のビューでプレビューを開きます。
- **複数の書き出し形式**：標準 PLY、圧縮 PLY、SPZ v4、単一ファイルの SOG、縦長または横長の MP4、スタンドアロンのオフライン HTML に書き出せます。SPZ の範囲外の座標は、確認のあとで書き出し用のコピーに対して調整できます。
- **ローカルでの処理**：COLMAP による再構成と Brush による学習はユーザーのコンピューター上で動き、利用できる場合は GPU による高速化を使います。
- **外観**：設定で「ライト」「ダーク」「システム設定に合わせる」から選べます。

### Gaussian の編集のショートカット

- 矩形選択では、マウスの左ボタンでドラッグすると選択を置き換え、`Shift + drag` で追加、`Ctrl + drag` で除外します。マウスの中ボタンで周回、右ボタンでパン、ホイールでズームします。
- 黄色のハイライトは一時的な選択を示します。`Delete` または `Backspace` を押すと選択した Gaussian を非破壊で削除し、`Esc` で一時的な選択を解除します。
- 矩形、球、ボックスの選択では、Invert selection を選ぶか `Ctrl + I`（macOS では `⌘ + I`）を押すと、選択または保持する点を切り替えます。
- 球とボックスの選択では、自動で正投影のビューになります。側面、正面、上面のビューを切り替え、ビューポートか数値の欄で範囲を調整します。
- Transform パネルの「Scene gizmo」で Move と Rotate を切り替えます。選択中のボタンをもう一度クリックするとギズモがオフになります。軸やリングを左ドラッグするとモデルを編集し、何もないところをドラッグするとカメラが周回します。リングと数値による回転は、どちらもモデルの中心を軸にします。ボタンを離すと 1 回の編集として確定し、`Esc` で現在のギズモのドラッグを取り消します。ギズモのモードはローカルに保存されます。
- `WASD` を押している間は、マウスで向きを変えながら移動できます。`W/S` は視線方向に前後移動し、上を向いて W を押すと上昇し、下を向くと下降します。`A/D` は水平に横移動します。キーを離すとカーソルが戻り、`Esc` で終了し、`Shift` で 3 倍の速度になります。ポインターロックを使えない場合は、従来のドラッグ操作を使えます。右下のスライダーで速度を 0.1× から 5.0× まで調整でき、このデバイスでの設定が記憶されます。速度はズームに連動し、透視投影のビューでのみ使えます。
- `Ctrl + Z` で元に戻し、`Ctrl + Shift + Z` または `Ctrl + Y` でやり直します。変形、切り抜き、削除の変更は 1 つの履歴を共有し、カメラの移動と一時的なハイライトは記録されません。

## アーキテクチャの概要

![OOOSplat のアーキテクチャ：共通タスクサービスと生成パイプライン](assets/screenshots/architecture-ja.svg)

## 処理パイプライン

```text
Videos or image sets
  │
  ├─ Video: inspect with FFprobe; sample each clip with its own retained target rate and working resolution, with RGBA frames and masks when needed
  ├─ Images: inspect headers and naturally sort each set; normalize orientation as needed and align working RGB, Alpha and masks
  ├─ COLMAP: auto-select CPU/CUDA for features; sequential video matching, exhaustive images by default, ordered matching above 100 images, and preset loop detection
  ├─ COLMAP: incremental reconstruction and registration validation, with bridge-frame recovery; two-view triangulation only for actual transparent images
  ├─ Panoramas: jointly reconstruct ordinary and ERP cameras; derive six faces only from registered ERP views
  ├─ MoGe-2 (optional): verified assistance when enabled; recoverable assistance errors fall back to ordinary training
  ├─ Brush: train Gaussian Splats on the selected GPU; Detailed plans training at source resolution
  └─ Validate the PLY and atomically publish final.ply
```

## システム要件

- Windows 11、x64。
- WebView2 Runtime への対応。
- 動画の書き出しには、WebView2 で WebCodecs の AVC に対応している必要があります。エンコードを使えない場合でもアニメーションモードは引き続き使え、書き出しが無効になっている理由を UI が表示します。
- Brush の学習に使える GPU のグラフィックスバックエンド。単体の GPU を推奨します。
- COLMAP の CUDA による高速化には、NVIDIA の GPU、Windows のドライバー 580.00 以降、Compute Capability 7.5 以上が必要です。これらの要件を満たさない場合、OOOSplat は自動的に CPU を使います。手動での設定は必要ありません。
- 元素材のコピー、入力画像、COLMAP のデータ、Brush の中間ファイル、最終的な PLY のための十分なディスク容量。長い動画、大きな画像シーケンス、高い品質プリセットでは、かなりの容量が必要になることがあります。
- インストーラーはマシン単位でインストールするため、管理者権限が必要になる場合があります。

### macOS 15+ Alpha（Apple Silicon のみ）

> 現在の配布物は、M1 以降の Apple Silicon の Mac 向けの、署名も公証もされていない `.app`/`.dmg` の Alpha です。Intel の Mac と Universal Binary には対応していません。

- ネイティブの arm64 の FFmpeg 8.1.2、本物のスタンドアロンの FFprobe、COLMAP 4.2.1 の Ceres CPU の CLI 専用版、OOOBrush ooo-v1.3.0 の CLI を同梱しています。
- ユーザーが Homebrew をインストールする必要はなく、OOOSplat が Homebrew やシステムの `PATH` にあるエンジンにフォールバックすることもありません。
- この Alpha では、COLMAP は常に CPU を使います。Brush は利用できる Metal のグラフィックスバックエンドを独自に選び、UI がこの違いを説明します。
- 初回起動時に、署名のない Alpha が Gatekeeper にブロックされることがあります。アプリの入手元と完全性を確認したうえで、[Apple の開き方の説明](https://support.apple.com/en-us/102445)に従い、システム設定 → プライバシーとセキュリティの「このまま開く」を使ってください。[macOS 15 以降では、Control キーを押しながらクリックして開く方法は使えなくなりました](https://developer.apple.com/news/?id=saqachfa)。

### Ubuntu 24.04 Alpha（x86_64 のみ）

> この Alpha では、Ubuntu 24.04 でビルドした x86_64 の `.deb` パッケージを提供します。Ubuntu 22.04、他の Linux ディストリビューション、本番環境へのデプロイへの対応はうたっていません。

- Ubuntu 24.04 LTS、x86_64。
- Brush が対応しているグラフィックスバックエンドとドライバー。Brush は公式に AMD、Intel、NVIDIA の GPU に対応しています。現在のエンドツーエンドの検証には NVIDIA を使いました。CPU のみのソフトウェアのグラフィックスバックエンドは未検証ですが、起動時のチェックで人為的にブロックしてはいません。
- ソースからのビルドには、Node.js 22.12+、Rust stable、Tauri 2 の WebKitGTK の開発用依存関係が必要です。`.deb` のユーザーはこれらの開発ツールを必要としません。
- Ubuntu のシステムの `ffmpeg`/`ffprobe`。自前でビルドしハッシュで固定した COLMAP 4.2.1 を同梱しており、apt や PATH から選ばれることはありません。
- OOOBrush ooo-v1.3.0 の Linux x86_64 の CLI。`npm run setup:engines` でインストールと検証を行います。

Ubuntu の依存関係は次のコマンドでインストールします：

```bash
sudo apt update
sudo apt install -y \
  build-essential curl file ffmpeg \
  libwebkit2gtk-4.1-dev libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev
```

グラフィックアダプターに合った動作する Vulkan のドライバーをインストールしてください。たとえば、NVIDIA のプロプライエタリなドライバーや、AMD/Intel 向けの Mesa です。同梱の COLMAP は、互換性のある NVIDIA のデバイスでは CUDA/Caspar を、それ以外では CPU/Ceres を使います。Brush はグラフィックスバックエンドを独自に選びます。CPU のみのソフトウェアの Vulkan は、まだエンドツーエンドで検証していません。

main ブランチの GitHub Actions の実行から `OOOSplat-0.9.3-x64-linux` の Artifact をダウンロードしたら、次のコマンドでインストールします：

```bash
sudo apt install ./OOOSplat-0.9.3-x64-linux.deb
```

`.deb` が Ubuntu のパッケージマネージャーでインストールするのは FFmpeg/FFprobe だけで、固定したバージョンの COLMAP と Brush のランタイムは同梱されています。

## インストールと使い方

サンプル素材：生成のワークフローをテストしたり試したりするには、[Quark Drive からダウンロード](https://pan.quark.cn/s/1dde892a1324)してください。

1. 0.9.3 のインストーラー公開後：Windows では `OOOSplat-0.9.3-x64-windows.exe` を実行します。Apple Silicon の Mac では `OOOSplat-0.9.3-arm64-macos.dmg` を開き、OOOSplat を「アプリケーション」にドラッグします。Ubuntu 24.04 では `sudo apt install ./OOOSplat-0.9.3-x64-linux.deb` を実行します。
2. OOOSplat を起動し、上部バーにある同梱エンジンの状態が正常であることを確認します。右上の `EN / 中文` を使うと、インターフェースの言語をすぐに切り替えられます。
3. 右側のタスク一覧（Task List）で「New Tasks」から下書きを選ぶか、「Add」をクリックします。Add files、Add folders、またはドラッグ＆ドロップで素材を追加します。素材ごとの判別が終わるのを待ち、種類がはっきりしない場合は、その素材の入力欄で通常かパノラマかの処理を選びます。「AI removal」では背景に「Keep subject」を指定し、前景から人物と影、空、または指定した物体を除去できます。両方のマスクを併用でき、「Combined preview」の切り替えは表示のみに反映されます。
4. プロジェクトのルートを選びます。OOOSplat は最後に使った場所を記憶します。
5. 「Generation quality」で Fast、Balanced、Detailed を選ぶと、動画は標準でそれぞれ 6、8、12 FPS で抽出されます。カメラの再構成とモデルの学習を個別に設定する場合は「Custom」を選びます。各エンジンで同じ3段階から選び、「Fine-tune」で選択中の設定を調整できます。マスクを使う場合は、3つの標準プリセットのいずれかを選んでください。「More settings」で動画ごとにフレームレートを調整できます。
6. Hardware で使用する GPU を確認・変更し、COLMAP の高速化と補助計算の利用可否を確認します。必要なら初期設定でオフの深度・法線補助を有効にしてから「Start Generation」を選びます。100 枚を超える画像セットごとに、開始前に撮影順への回答が必要です。深度合成したマクロ画像では Unordered を選んでください。
7. 右側のタスク一覧でプロジェクトを選び、左側の各ステップを開くと、設定、進捗、ログを確認できます。プリセットまたは Custom での手動生成が成功すると、新しいモデルが自動的に適用されます。カメラの再構成結果を再利用できる場合は、現在の学習ステップの横にある「Train again」で再学習できます。成功すると新しいモデルに切り替わり、キャンセルや失敗の場合は元のモデルが維持されます。以前のモデルは元のステップから読み取り専用でプレビューできます。Agent が個別に学習した候補を採用するには、「Use this version」を選んで確定します。
8. 「Preview → Adjust」でモデルを編集します。変形、切り抜き、削除はプロジェクトに自動で保存され、各プロジェクトのビューはこのデバイスにローカルで保存されます。「Save edits」は、現在の編集とビューが保存されたことを確認するためのものです。標準 PLY、圧縮 PLY、SPZ、SOG は「Export」から直接選べ、形式をもう一度確認する手順はありません。Adjust と Animation のどちらでもモデルを書き出せます。
9. Animation に切り替えて Portrait か Landscape を選び、Export → Export video を使うと、それぞれ 1080×1920 または 1920×1080 の、30 FPS、23 秒の MP4 が書き出されます。Adjust と Animation のどちらでもオフラインの HTML を書き出せます。書き出しには現在の編集が使われ、キャンセルでき、完了すると出力先のフォルダーを開けます。
10. 細部を追加するには、完了したプロジェクトで Reshoot を選びます。新しい素材と種類を選び、必要に応じて品質と Automatic retry を調整してから、モデルの状態についての質問に答えます。通常の入力では、撮影の設定が同じかどうかも尋ねられます。別途プランを確認する手順はありません。Automatic retry を有効にすると、必要な場合に時間のかかるフォールバックを使えるようになります。新しいビューと古いビューは重なり合い、同じシーンを写している必要があります。

## 品質プリセット

シーケンシャルな動画と、順序が確認された画像のマッチングでは、デフォルトでプリセットのループ検出を使います。有効なループが見つかるとは限りません。再撮影では古いビューと新しいビューを別々にマッチングし、順序のある新しいビューの間ではウィンドウ 10 とプリセットのループ方針を使います。補完は Automatic retry とは独立しています。

新規タスクでは、すべてのカメラをまとめて最適化する頻度を下げています。同じプロジェクト内で検索対象の画像が同じなら、検索インデックスを再利用できます。検索範囲を広げても検証済みの対応関係に変化がなく、既存の再構成が有効な場合は、再構成を繰り返しません。既存タスクの続行には保存済みの方針を使います。[SfM 比較テスト](tests/sfm-speed/README.md)

新たに手動でサンプリングした実行では、初回の登録率が 80% を下回り、有効な初期モデルがある場合、登録されなかった区間で、狙いを絞ったブリッジの試行を 1 回行うことがあります。追加するのは実際の初期フレーム数の最大 20% までで、利用できる元のフレーム数が上限になります：初期フレームが 360 なら追加は最大 72 で、100% のサンプリングでは何も追加しません。30 フレームの最小値は引き続き適用され、それより短い素材では利用できるすべてのフレームを使います。デフォルトのサンプリングでは、下記の候補の予算を維持します。中断された古い実行は、保存済みのルールを維持します。1.2× の上限が制御するのはフレーム数であって、時間や成功率ではありません。[ブリッジのルールと検証](docs/MANUAL_BRIDGE_V3.md)を参照してください。

以前の最適化の挙動は、現在は標準になりました。Fast/Balanced は作業解像度の制限を維持し、Detailed はアップスケールせずに元の学習解像度を使います。画像では有効な入力をすべて残します。Fast/Balanced/Detailed の動画はデフォルトで 6/8/12 FPS を残します。動画のコントロールで選ぶのはサンプリング後のフレームレートで、1 FPS と 30 フレーム以上の確保を考慮した動的な下限から、元の全フレームを残すフレームレートまで選べます。[生成のデフォルト設定](docs/GENERATION_POLICY.md)と[従来の設定ガイド](docs/pipeline-optimization-config.en.md)を参照してください。

下の表は通常の素材に対する 3 つのプリセットの既定値です。Custom では選択した再構成と学習の設定が使われます。登録された学習ビューの有効ピクセル数と再構成トラックの平均の長さから点数の上限を決めます。Fast/Balanced/Detailed の係数は 0.2/0.3/0.4 です。実際の学習サイズで数え、完全に透明な領域と前景マスクで除外した領域は含めません。初期化の点が黙って取り除かれることはありません。[点数上限の計算式と範囲](docs/FINE_SPLAT_BUDGET.md)を参照してください。

パノラマには専用の学習レシピを維持し、点数の上限は同じ有効ピクセル数のルールで計算します。Fast/Balanced/Detailed の係数は 0.6/0.8/1.0 です。Detailed は元の ERP を保ち、アップスケールせずに `floor(ERP width / 4)` で各面を導きます。重複しない各面の有効領域と元の球面再構成トラックを使用します。混在素材では一つの上限を計算します。上限は、実際に達する数、品質、十分なメモリのいずれも保証しません。

| プリセット | デフォルトの初期／ブリッジ候補の目標 | 動画の作業時の長辺 | COLMAP の長辺／最大特徴点数 | Brush の学習 |
| --- | ---: | ---: | ---: | --- |
| Fast | 6 / 9 FPS | 最大 1,600 | 1,200 / 4,096 | 8,000 イテレーション、学習画像の長辺は最大 1,600、有効ピクセル数／トラックによる予算（係数 0.2） |
| Balanced | 8 / 12 FPS | 最大 1,920 | 1,600 / 8,192 | 15,000 イテレーション、学習画像の長辺は最大 1,920、有効ピクセル数／トラックによる予算（係数 0.3） |
| Detailed | 12 / 15 FPS | 元の解像度 | 3,200 / 16,384 | 30,000 イテレーション、元の学習解像度、有効ピクセル数／トラックによる予算（係数 0.4） |

短い動画では、元の素材に十分なフレームがあれば、選ぶフレームの最小値を 30 とします。そのため、初期と候補のサンプリングレートが表の目標を超えることがありますが、元の FPS やフレーム数を超えることはありません。

対応版 Brush では新規タスクで低 VRAM モードを自動的に使用します。点数の上限には上記の計算式と初期点数の大きい方を採用し、VRAM 容量による追加の制限は設けません。Detailed の解像度は変わりません。既存のタスクは保存済みの設定を維持します。旧版 Brush（`ooo-v1.2.0` を含む）は FP32 を使用し、自動リトライが有効な場合は従来どおり VRAM 1 GiB あたり 50 万点（容量不明時は 100 万点）に制限します。

低 VRAM モードでもメモリ不足は起こり得ます。自動リトライが有効で、Brush が GPU のメモリ不足と失敗時の点数を明示した場合、解像度を変えずにその点数の 80% を上限として最大 1 回再試行します。初期点数を下回る場合や上限を下げられない場合は再試行しません。互換性のためのフォールバックとフレーム補完は独立しています。

失敗、キャンセル、中断したタスクは、いずれも Continue generation で処理します。完了した作業を検証して再利用し、保存済みの方針、学習解像度とステップ数、再撮影の処理経路、消費済みの自動対処回数を維持します。実際に再学習する際は保存済みの点数上限と保存方式を検証し、すでに使った点数削減の制約とリトライ回数を維持します。有効な学習結果の候補があれば公開処理だけを再開し、未完了の学習ではオプティマイザーの状態を復元しません。元のファイル、公開済みのモデル、編集は保持されます。

## プロジェクトとファイルの場所

**現在のモデルを探す**には、右側のタスク一覧で完了したプロジェクトを選びます。左側で現在のモデルの学習ステップを開き、「Preview model」の隣にある「Locate model」をクリックします。右側の「Show in file manager」はプロジェクトのフォルダーを開きます。

- 元の PLY の場所は `ooosplat --json project inspect <プロジェクトID>` の `project.finalPly` で確認できます。プロジェクト直下の `final.ply` は古いバージョンのままの場合や、存在しない場合があります。
- 編集を反映したコピーが必要な場合は、現在のプロジェクトの「Preview」を開き、「Export → Standard PLY」を選びます。再学習中に開いたプレビューには以前のモデルが表示され続けます。新しいモデルが反映されてからプレビューを開き直して書き出してください。

新しいプロジェクトごとに、指定したルートの下に専用のフォルダーが作られます。内容は生成方法とモデルの履歴によって異なります。

```text
<projects-root>\<yyyyMMdd-HHmmss_source-name>\
  final.ply             通常生成の初回モデル（存在しない場合や旧版の場合あり）
  model-<version>\
    final.ply           このバージョンのモデル（Custom での生成、再学習など）
  project.json          Project metadata and result metrics
  edit.ply              Exported edits; safely replaced on later PLY exports (optional)
  edit.compressed.ply   Compressed PLY export (optional)
  edit.spz              SPZ v4 export (optional)
  edit.sog              単一ファイルの SOG の書き出し（任意）
  preview.mp4           First optional animation-preview video export
  preview-2.mp4         Later video exports are automatically numbered
  preview-landscape.mp4 Landscape video (later exports are automatically numbered)
  preview.html          Offline viewer (later exports use preview-2.html, etc.)
  state.json            Pipeline state
  source\
    input.<ext>         Source-video copy (video projects)
    images\             Normalized source copies (image-sequence projects)
  work\
    frames\             Extracted or prepared input images
    colmap_frames\      Dedicated COLMAP images, byte-identical to prepared input
    masks\              COLMAP masks for transparent input (when needed)
    reshoot-masks\      COLMAP masks for reshoot input (when needed)
    colmap\             COLMAP database and sparse reconstruction
    brush\              Brush dataset and training intermediates
  logs\                 Complete FFmpeg, COLMAP, and Brush engine logs
```

プロジェクト名からは、Windows で使えない文字が取り除かれます。名前が重複した場合は、`-2` や `-3` のような接尾辞が付きます。

アプリケーションの設定とプロジェクトのインデックスは、次の場所に保存されます：

```text
%LOCALAPPDATA%\SplatStudio\settings.json
%LOCALAPPDATA%\SplatStudio\project-index.json
%LOCALAPPDATA%\SplatStudio\tasks.json
%LOCALAPPDATA%\SplatStudio\telemetry.json
```

これらは Windows のパスです。macOS と Linux では、それぞれのローカルのアプリケーションデータのディレクトリを使います。開始していない下書き、UI の設定、プレビューのビューはローカルの WebView のストレージに保存され、プロジェクトのファイルと一緒には移動しません。

## 匿名の利用統計

OOOSplat は、安定性と段階ごとの所要時間を把握するため、デフォルトで匿名の利用統計を収集します。右上の **Settings -> Privacy** でいつでもオフにでき、オフにすると匿名の分析のリクエストは送られません。

送信される内容：

| フィールド | 説明 |
| --- | --- |
| インストール ID | 初回起動時に生成されるランダムな UUID。ハードウェアのシリアル番号、MAC アドレス、デバイスのフィンガープリントは読み取りません |
| アプリのバージョン、OS、CPU のアーキテクチャ | たとえば `0.9.3` / `windows` / `x86_64` |
| イベント名 | `daily_active`、`generation_started`、`generation_completed`、`generation_failed`、`pipeline_stage_completed`、`planner_evaluation`。`daily_active` は 1 日に最大 1 回送られ、アプリのバージョンが変わった日にはもう 1 回送られます |
| 品質プリセットと入力の種類 | `balanced` / `video` のような列挙値。画像入力では `images`、画像と動画の混合入力では `mixed` を報告します |
| 段階ごとと全体の所要時間 | ミリ秒。通常の生成ではデスクトップ、CLI、MCP で共通の集計方法を使います。一時停止やレビュー後の再開を新たな開始として数えず、待ち時間は除外します。失敗後の再試行は別に計測し、キャンセルは失敗に含めません |
| 基本的な生成イベントでのフレーム数と動画の長さ | 区間に丸めた値。Planner の評価には、実際の素材と再構成の数も含まれます |
| 自動最適化の効果の指標 | 匿名の素材の寸法と数、プラン、登録された画像と 3D 点、ブリッジによる回復、Brush の設定、Splat の数、PLY のサイズ、段階ごとの所要時間。生成、再開、再撮影のいずれでも記録し、既存のフィールドの意味を保ちます。Planner の状態の代わりにリトライの同意を使うことはありません。正確に表現できない素材の寸法やフレーム計画は空欄とします |
| 深度・法線補助 | 保存された設定、実際の学習補助モード、MoGe-2 推論と学習前の自由空間計算で確認された CPU / WebGPU バックエンド、所要時間、キャッシュの再利用、フォールバック理由の列挙値。不明な値は空欄とします |
| Planner の GPU の情報 | ベンダーの列挙値と検出した VRAM の合計。アダプターの完全な名前やデバイスのシリアル番号は含みません。取得できない値は空または不明のままです |
| 失敗した段階とエラーコード | `colmap_mapper_failed` のような列挙値。生のエラーのテキストは含みません |

匿名の分析で送られることのないもの：動画、画像、PLY ファイルを含む元の素材、ファイル名、パス、プロジェクト名、ログとコマンドの出力、ユーザー名やあらゆる個人情報。

### 任意のエラーレポート

画像検索インデックスの再利用や、GPU メモリ不足時に Brush が確認した点数など、その他の実行記録は匿名統計に含まれません。エラーレポートをプレビューして送信に同意した場合に限り、その実行の概要を添付します。プレビューでの浮遊点除去の強さや結果は収集しません。

生成が失敗したあとで **Send error report** を選び、伏せ字処理済みのレポート全体を確認してから **Agree and send** を選びます。レポートには、失敗の理由、エラーの詳細、失敗時点の最新のログの抜粋（最大 200 行 / 64 KiB）、アプリのバージョン、システムのバージョン、検出できるすべてのグラフィックカードが含まれます。素材、モデル、デバイスのシリアル番号、匿名のインストールの識別子は含みません。パス、ファイル名、ユーザー名は取り除かれます。取得できないハードウェアのフィールドは空のままで、実際の GPU を推測することはありません。

同意は別個の 1 回限りのものです：匿名の分析を無効にしたままでも、それを有効にすることなくレポートを送れます。プレビューをキャンセルすると何もアップロードされません。失敗した場合は手動でのみリトライでき、送信に成功するとレポートの ID が表示されます。ローカルのレポートとプレビューは、確認の時間制限なしに現在のアプリのセッションの間は有効で、アプリを閉じると消去されます。サーバーが受け取ったレポートは 30 日間保持されます。受信側のサービスがデプロイされていない場合やネットワークが使えない場合、アプリは成功したと主張するのではなく、送信の失敗を報告します。[受信サービスの統合ガイド](server/diagnostics/README.md)を参照してください。

## 同梱エンジン

| エンジン | 現在の `main` が使用するバージョン／ビルド | 用途 |
| --- | --- | --- |
| FFmpeg / FFprobe | Windows x64 は固定した 8.1 系の LGPL の共有ライブラリ版の月末ビルド（n8.1.3-9-g29e619e767）、macOS arm64 は 8.1.2 の LGPL の共有ライブラリ版、Ubuntu はシステムのパッケージ | 動画の解析とフレームの抽出 |
| COLMAP | `4.2.1-runtime.3`。Windows/Linux は CUDA + Caspar/Ceres、macOS は Ceres CPU | 特徴点の抽出、マッチング、カメラの再構成。PNG の XMP からピクセル単位の焦点距離を直接読み取るため、アプリ側の補正は不要 |
| Brush | OOOBrush ooo-v1.3.0。Windows/Linux x64、macOS arm64 | ヘッドレスの Gaussian Splatting の学習と PLY の書き出し |

Windows、Ubuntu、macOS の入手元と完全性の方針は、[`engines/manifest.json`](engines/manifest.json)、[`engines/manifest.linux.json`](engines/manifest.linux.json)、[`engines/manifest.macos.json`](engines/manifest.macos.json) に記録されています。大きなエンジンのファイルは Git にコミットされておらず、開発者は `npm run setup:engines` で復元します。リリースのビルドでは、入手元、ハッシュ、アーキテクチャ、動的ライブラリの依存関係の閉包、Brush の CLI の互換性を検証します。

サードパーティのライセンスと通知は [`licenses/`](licenses/) にあります：

- FFmpeg：Windows では LGPL-3.0-or-later、macOS では LGPL-2.1-or-later。どちらのビルドも GPL/nonfree のコンポーネントを無効にしています。
- COLMAP：BSD-3-Clause。
- Brush：Apache-2.0。

## ローカルでの開発

### COLMAP の開発用パッケージをダウンロードする

Windows と Ubuntu では、`npm run setup:engines` が COLMAP と Brush をダウンロードして検証します。Windows では固定したバージョンの FFmpeg/FFprobe も復元し、Ubuntu ではシステムの FFmpeg/FFprobe を使います。macOS では、下記の Apple Silicon の開発ワークフローでランタイムを準備します。

- COLMAP は [**ooosplat-colmap**](https://github.com/ooolabdev/ooosplat-colmap/releases/tag/colmap-4.2.1-runtime.3) からダウンロードされます。
- Brush は [**OOOBrush**](https://github.com/ooolabdev/OOOBrush) からダウンロードされます。

手動でインストールする場合は、各リポジトリの Releases ページから自分のプラットフォーム用のパッケージをダウンロードします。展開した COLMAP の中身を次の場所にコピーします：

- Windows：`engines/colmap/`（`bin/colmap.exe`）。
- Linux：`engines/linux/colmap/`（`bin/colmap`）。
- macOS：`engines/macos/arm64/colmap/`（`bin/colmap`）。

ランタイムのライブラリ、ライセンス、メタデータは、ラッパーのディレクトリを追加せずにまとめておいてください。`npm run dev:local` と `npm run build:local` も、固定したバージョンの OOOBrush のリリースを準備して検証します。

ディレクトリの構成と検証の詳細は、[エンジンの開発用パッケージのガイド](engines/README.md)を参照してください。

Ubuntu と macOS でソースコードから推論機能を試すには、エンジンと Python 3.11 を準備してから `npm run prepare:inference` を実行してください。Windows x64 では標準の開発コマンドが推論リソースを自動で準備します。

ローカルの開発キャッシュの場所を変更する場合は、Git の管理対象外となる `.ooosplat-dev.local.json`（例：`{"env":{"CARGO_HOME":"../cargo-cache"}}`）を任意で作成できます。ローカルで `npm run tauri -- dev` を実行する際にのみ読み込まれ、通常の Fork、CI、パッケージの作成には設定不要です。

### Windows の開発環境

- Node.js 22.12 以降。
- Rust stable、ターゲットは `x86_64-pc-windows-msvc`。
- Desktop development with C++ を含む Visual Studio 2022 Build Tools。
- Tauri 2 が必要とする WebView2 の開発／実行環境。
- `python` コマンドで実行できる Python 3.11 以降。

リポジトリまたはワークツリーのルートで実行します。初回起動時に不足している npm パッケージとエンジンをインストールし、推論プログラムをビルドします。次回からは既存のファイルを再利用します。オプションの切り抜きモデルはアプリ内で必要に応じてダウンロードできます。

```powershell
npm run tauri -- dev
```

### Ubuntu 24.04 Alpha の開発

Ubuntu のシステムの依存関係、Node.js、Rust をインストールしたら、次を実行します：

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

リポジトリのルートで `./scripts/start-app-linux.sh`（または `npm run start:app:linux`）を実行すると、ローカルのエンジンとライセンスの対応を検証し、ソースが変わった場合だけリリース用の実行ファイルをビルドし直して、OOOSplat を起動します。

Ubuntu のセットアップでは、検証済みの COLMAP を `engines/linux/colmap/` に、Brush を `engines/linux/brush/` に復元します。FFmpeg/FFprobe はシステムのパッケージのままです。`.deb` には COLMAP/Brush が組み込まれており、システムの COLMAP には依存しません。

Ubuntu 24.04 Alpha の CI ワークフローは `.github/workflows/ubuntu.yml` にあります。標準の GitHub のランナーで、フロントエンドのテスト／ビルド、ライセンスの対応、Rust のテスト、Clippy、FFmpeg の統合、`.deb` の作成、パッケージの検証、インストーラーと SHA-256 のアップロードをカバーしています。Brush のエンドツーエンドのカバーには、動作するグラフィックスバックエンドを持つホストかセルフホストのランナーが必要です。パイプライン全体は現在 NVIDIA で検証しています。AMD、Intel、ソフトウェアの Vulkan でのテスト結果を歓迎します。

### macOS 15+ Apple Silicon Alpha の開発

Node.js、Rust、Xcode Command Line Tools を入れた Apple Silicon の Mac で、次を実行します：

```bash
npm ci
npm run setup:engines
npm run verify:engines
npm run verify:licenses
npm run tauri -- dev
```

上記のダウンロードして起動するワークフローには、混在した macOS のランタイムがハッシュで固定されている必要があります。`engines/manifest.macos.json` にある配布物のハッシュは現在空なので、通常の `setup:engines` はインストールを拒否します。最初のローカルの開発では、[macOS の CI ワークフロー](.github/workflows/macos.yml)に従って FFmpeg/Brush のアーカイブをビルドして検証する必要があります。COLMAP は、別途固定した `ooosplat-colmap` のリリースからインストールされます。この制限はソースからの開発環境の準備に関するもので、すでにエンジンを含むインストーラーの利用には関係ありません。

ソースからのビルドに必要なものは、Homebrew が `npm run setup:build-deps:macos` で用意し、続いて `npm run build:engines:macos` を実行します。macOS の CI は、その実行のローカルのアーカイブを検証してから、署名のないアプリと DMG を作成します。マニフェストのアーカイブの通常のダウンロードを有効にする前に、アーカイブと完全性のファイルのハッシュを確認して固定してください。

### テストとチェック

普段のチェックには `npm test` を使います。Windows の生成レシピテストは `npm run test:e2e` で実行し、`--grep` で個別のケースを選べます。Playwright で実際のウィンドウを操作し、模擬エンジンで複数素材、繰り返しの再撮影、各段階で中断したタスクの続行を確認します。実際の学習や画質評価は行いません。[実行ガイド](tests/e2e/README.md)

```powershell
# Frontend tests
npm test

# Frontend production build and TypeScript type-check
npm run build

# Rust tests
cargo test --manifest-path src-tauri\Cargo.toml

# Rust static checks
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings

# Bundled engine version, hash, and CUDA runtime checks
npm run verify:engines

# First-party and third-party license checks
npm run verify:licenses
```

### Windows のインストーラーをビルドする

```powershell
npm run package:windows
```

NSIS のインストーラーは次の場所に書き出されます：

```text
dist-artifacts\OOOSplat-0.9.3-x64-windows.exe
```

最初のビルドの前に `npm run setup:engines` を実行し、ビルド用の Python 3.11 を用意してください。正式なパッケージングでは固定バージョンの MoGe-2 とネイティブ推論ランタイムをダウンロードして検証し、以降はローカルキャッシュを再利用します。インストール後に Python やモデルの追加取得は不要です。モデル本体は約 419 MB です。

## CLI

先に OOOSplat を起動し、`ooosplat` を実行します（従来の `splatstudio` も利用可能）。GUI・CLI・MCP は同時に 1 件だけ実行できます。アプリが閉じていると `CLIENT_NOT_RUNNING` を返します。ローカル CLI の利用に MCP の有効化は不要です。

`generate` で一連の処理を新しく始めると、プロジェクトが自動的に作成されます。`extract`（別名 `process`）、`mask`、`sfm`、`geometry`、`train` を個別に実行する場合は、`--project-id UUID` でプロジェクトを指定します。`project create --name NAME` で先に作成するか、元素材から始めるときに `--new-project NAME` で新規作成することもできます。2 つのプロジェクト指定オプションは併用できません。

`sfm`、`geometry`、`train` では、`--from-artifact UUID` で前のステップの成果物が属するプロジェクトを引き継げます。プロジェクト ID も指定する場合は一致が必要です。`--dry-run` でも所属を確認し、プロジェクトは作成しません。個別の学習結果は、`artifact adopt` で明示的に採用したときに初めて現在のモデルになります。

`--no-wait --json` で受付時に操作 ID を取得します。端末を閉じても受け付けた処理は止まりません。プロジェクトの履歴を展開するか、`ooosplat task list` で確認できます。[ステップ実行・再開と制御権のガイド（中国語）](docs/desktop-cli.md)も参照してください。

複数 GPU 環境では、先に `generate ... --inspect` でローカルのデバイス ID を確認し、`--gpu <device-id>` で具体的な GPU を選択できます。保存済みの既定 GPU がない場合、CLI は候補を表示して停止し、自動選択は行いません。

```powershell
# 同梱エンジンの状態を確認
ooosplat health

# 動画のメタデータを取得
ooosplat probe "D:\Videos\orbit.mp4"

# フレームを書き出さずに抽出計画を確認
ooosplat plan "D:\Videos\orbit.mp4" --quality balanced

# 新規プロジェクトでフレームを抽出し、プロジェクトと成果物を確認
$frames = ooosplat --json extract "D:\Videos\orbit.mp4" "D:\Frames" --new-project "周回撮影" --quality fast | ConvertFrom-Json
ooosplat --json project list
ooosplat --json project inspect $frames.projectId
ooosplat --json artifact list --project-id $frames.projectId

# 一連の処理を実行
ooosplat generate "D:\Videos\orbit.mp4" --projects-root "D:\Splat Projects" --quality balanced

# 連続画像の場合は同じコマンドにフォルダーを指定
ooosplat generate "D:\Photos\object" --projects-root "D:\Splat Projects" --quality balanced

ooosplat --json control status
ooosplat --json task list
```

開発時はアプリを起動する前に `OOOSPLAT_ENGINE_DIR` を設定してください。CLI の `--engine-dir` は同じ Brush 実行ファイルを指しているか確認するだけで、実行エンジンを切り替えません。

Linux の FFmpeg/FFprobe は、それぞれ個別の環境変数／PATH による検出を維持します。Brush のデフォルトは管理下の `linux/brush/brush_app` で、PATH へのフォールバックはありません。診断用に明示的に `OOOSPLAT_BRUSH` で上書きする場合は、新しい CLI に対応している必要があります。COLMAP は管理下のルートの下にある `linux/colmap/bin/colmap` としてのみ解決され、個別の `OOOSPLAT_COLMAP` や PATH へのフォールバックはありません。

## エージェントの接続

OOOSplat を開いたまま、**Settings → Agent integration** で Codex、Claude Code、WorkBuddy、dsh のいずれかを設定し、選んだクライアントで新しいセッションを開始します。接続設定だけでは操作権は移りません。実行を任せるときに上部バーで **Agent** に切り替えてください。標準では同梱の CLI を利用するため、MCP は不要です。[操作とレビューの手順](docs/desktop-cli.md)もご覧ください。

## MCP（オプション）

Settings → Agent integration → MCP settings で有効にすると、Codex などのローカルの AI エージェントが、通常／パノラマの入力を確認し、生成と再撮影の回答を集め、タスクを開始／再開し、状態とログを読めるようになります。エージェントは、プレビューを開かずに、保存済みの編集を標準 PLY、圧縮 PLY、SPZ、SOG として書き出すこともできます。ファイルはプロジェクトの `exports/` ディレクトリにとどまり、SPZ の範囲の調整にはユーザーの承認が必要です。このサービスはデフォルトでオフで、`127.0.0.1` でのみ待ち受け、トークンは必要ありません。

MCP では、内蔵された深度・法線補助のリソース状態、実際の高速化処理と再試行の記録、保存済みの浮遊点除去設定を確認・書き出しできます。新規タスクの `generation_policy.geometryAssistanceEnabled` のデフォルトは `false` です。リソース検証の成功は GPU 推論の成功を保証しません。明示的に有効にした補助が利用できない場合は、無効にする前にユーザーの同意が必要です。

接続と設定の例は [MCP のドキュメント](docs/mcp-v1.md)を参照してください。

## よくある質問

### COLMAP が GPU ではなく CPU を使っているのはなぜですか？

生成前に Hardware で使用する GPU を選べます。Windows と Ubuntu では、固定したバージョンの CUDA のランタイムが正常で、NVIDIA のドライバー 580.00 以降と Compute Capability 7.5 以上であることが確認できた場合に、OOOSplat は選択した対応 GPU で COLMAP の高速化を有効にします。Caspar では、さらに小さな BA のテストに成功する必要があります。失敗した場合は Ceres CPU を選びますが、それ以外の点で利用できる SIFT の GPU による高速化は無効にしません。設定のページには検出した能力が表示され、実行中のタスクの詳細とログには実際に使われているバックエンドが表示されます。バックグラウンドでの検出が一時的にタイムアウトしても、実行中のタスクが CPU に切り替わることはありません。macOS の COLMAP は CPU を使い、Brush はグラフィックスバックエンドを独自に選びます。

新しい互換性のある通常生成、再撮影、Bridge は、共通の BA 選択を使います。特徴点の合計と幾何検証済みマッチの合計がどちらもデフォルトの 200 万以上で、GPU、カメラ、制約に互換性がある場合、ローカル BA は Ceres、グローバル BA は Caspar を使います。ERP、ERP を含む混在素材、GPS の位置事前情報を使う再構成では引き続き Ceres を使います。既存のタスクは保存済みの適用範囲を維持します。Caspar から Ceres への互換性のためのフォールバックは Automatic retry とは独立しており、GPU を使えば必ず速くなるわけではありません。

### OOOSplat はさまざまな GPU の組み合わせをどう扱いますか？

COLMAP と Brush は別々の段階です。互換性のある NVIDIA GPU が優先して推奨され、ない場合は利用可能なグラフィックスアダプターの優先順位に従います。他の GPU も直接選択でき、各タスクで使用するデバイスと実行プランが保存されます。

| 選択したデバイス | COLMAP | Brush の学習 |
|---|---|---|
| Windows／Ubuntu：CUDA 対応 NVIDIA | 選択した GPU で CUDA、条件を満たせば Caspar | 選択した Vulkan グラフィックスアダプター |
| Windows／Ubuntu：AMD、Intel、CUDA 非対応 NVIDIA | CPU／Ceres | 選択した Vulkan グラフィックスアダプター |
| macOS：Apple Silicon | CPU | 選択した Metal GPU |
| 利用可能なハードウェアグラフィックスバックエンドがない | CPU | 起動は保証されません。CPU のみのソフトウェア描画はエンドツーエンドで未検証です |

同じ型番の GPU が複数ある場合もシステムのアダプター順で選択できますが、物理的な識別には限界があります。実際のデバイスはタスクの記録とエンジンのログで確認できます。

新しい方針では、Detailed は VRAM による Low、Standard、Large の段階分けではなく、元の学習解像度を使います。通常とパノラマの予算は、上記の品質プリセットにあるそれぞれのルールに従います。学習を開始できても、あらゆる解像度や点数に十分なリソースがあるとは限りません。

アダプターの強制選択と AMD の暗黙のレイヤーの回避策は、個々の `brush_app.exe` の子プロセスにだけ渡されます。OOOSplat は、システムの環境、ドライバーの設定、他のアプリケーションを変更せず、Brush を D3D12 に切り替えることもしません。AMD のみのシステムには、AMD の暗黙のレイヤーの回避策は適用されません。

Brush のログに `Device Lost` と出た場合、OOOSplat はそれを GPU の OOM と区別し、OOM のリトライは行いません。コンピューターを電源につなぎ、GPU を多く使う他のアプリケーションを閉じ、Windows の設定 → システム → ディスプレイ → グラフィックで `brush_app.exe` を高パフォーマンスに設定してください。点の上限を下げた 1 回のリトライには、上記のとおり、明示的な GPU の OOM、Automatic retry の有効化、信頼できる数が必要です。

M シリーズの CPU と GPU はユニファイドメモリを共有しますが、新しい方針では、それを理由に Detailed を Low に格下げすることはありません。ネイティブの解像度での学習は、それでも利用できるリソースを超えることがあります。新しい方針での macOS と Linux のエンドツーエンドのハードウェアのカバー範囲については、検証の記録を参照してください。

### OOOSplat が低い登録率について警告するのはなぜですか？

登録率が低いのは、たいてい COLMAP が連続して重なり合う視点を十分に見つけられなかったことを意味します。タスクは引き続き Brush に進みますが、結果の品質に影響することがあります。露出が安定し、フレームが鮮明で、動きが連続していて、視点が十分に重なる周回の動画を使ってください。速い回転、強い反射、単色の広い領域、動く被写体は避けてください。

### プロジェクトがディスク容量を多く使うのはなぜですか？

各プロジェクトは、診断と再開のために、元素材のコピー、入力画像、COLMAP のデータ、Brush の中間ファイルを保持しています。画像シーケンスでは、物理的なコピーの重複を減らすために内部のハードリンクを優先して使います。結果を確認したら、Projects の Delete を使ってプロジェクト全体をごみ箱に移してください。

### final.ply を OOOSplat で直接表示できますか？

はい。右側のタスク一覧で完了したプロジェクトの「Preview」を選ぶと、その `.ply` が専用のプレビューのワークスペースで開きます。「Adjust」では、モデル全体の Transform と、矩形、球、ボックスによる Gaussian の選択ができ、非破壊の削除、切り抜き、反転、元に戻す、やり直しに対応しています。編集はプロジェクトに自動で保存されます。「Save edits」は、モデルのファイルを作らずに、現在の編集とビューが保存されたことを確認するためのものです。「Export」からモデルの形式を直接選ぶと、編集したモデルを作成するか安全に置き換え、元の `final.ply` は変わりません。開き直すと保存済みの編集が復元されます。信頼できる学習カメラがあれば最初の学習ビューを優先し、なければ従来の互換ビューを使用します。黄色の選択と元に戻す履歴は、セッションをまたいで残りません。「Animation」では、5 秒の表示演出、8 秒の衝撃波、連続した周回、透かし入りの縦長／横長の MP4 の書き出し、オフラインの HTML の書き出しが加わります。外部の標準／圧縮 PLY、SOG、SPZ、SPLAT、KSPLAT のファイルは「Completed → Import」から取り込めます。LCC/LCC2、Streamed SOG、2DGS、通常の点群の PLY ファイルには対応していません。

`W/S` は現在の視線方向に前後移動し、S は W と逆向きに進みます。`A/D` はカメラの水平方向の向きに合わせて横移動し、俯仰や傾きには影響されません。デフォルトでは 1 秒あたり現在の表示の高さの 15% の速さで進みます。右下のスライダーで 0.1×〜5.0× の倍率をかけられ、`Shift` でさらに 3 倍の速さになります。Auto locate view は、どのビューからでも最初の学習カメラに戻ります。パノラマのプロジェクトでは、最も早い有効な登録済み画面の front 面を使います。信頼できる学習カメラがない場合は無効になります。信頼できる学習カメラがあるプロジェクトは、プレビューを開くたびにそのビューを優先します。参照カメラがない場合は従来の互換ビューを使用します。[ナビゲーションのノート](docs/PREVIEW_NAVIGATION.md)を参照してください。

### 非常に大きな PLY ファイルをプレビューできますか？

256 MiB を超える PLY ファイルは、転送中にファイル全体をバッファーすることを減らすため、約 1 MB ずつの Range リクエストで読み込みます。これによって SH のデータが圧縮、ダウンサンプリング、破棄されることはありません。解析、並べ替え、GPU のテクスチャには引き続き RAM と VRAM が必要です。モデルを開けるかどうかはそのサイズとデバイスによるので、大きなモデルがすべて読み込めるとは限りません。

### どのモデルの形式で書き出せますか？

プレビューの Export メニューは、モデル、縦長／横長の動画、単一ファイルのオフライン HTML に対応しています。モデルの選択肢：

| 形式 | 用途とサイズ |
| --- | --- |
| 標準 PLY | 完全な精度で、たいてい最も大きい。アーカイブや編集の継続向け |
| 圧縮 PLY | 小さく、非可逆。互換性のあるビューアーが必要 |
| SPZ v4 | 非常に小さく、非可逆。共有向け |
| 単一ファイルの SOG | たいてい圧縮率がより高く、非可逆。Web での表示向け |

SOG と SPZ はたいてい小さくなりますが、実際のサイズはさまざまで、圧縮によって細部に影響が出ることがあります。処理は形式を選んでから始まり、中間の PLY は作りません。元の `final.ply` は変わらず、失敗やキャンセルの場合も既存の書き出しは保持されます。圧縮は推定メモリ量のしきい値で止められなくなりましたが、大きなモデルではメモリが足りなくなれば失敗することがあります。SPZ の座標がその範囲を超える場合は、書き出し用のコピーだけを中央に寄せ、必要なら均一に縮小するために、明示的な確認が必要です。位置、寸法、単位が変わることがあり、安全にエンコードできない場合は書き出しを止めます。[書き出しのノートと検証の記録](docs/model-export-verification.md)を参照してください。

オフラインの HTML は編集を保持し、表示とアニメーションの再生に対応していますが、編集には対応していません。大きなモデルは、引き続きデバイスの RAM と VRAM に制限されます。

## 技術

- デスクトップのフレームワーク：Tauri 2
- バックエンド：Rust と Tokio
- フロントエンド：React 19、TypeScript、Vite、Zustand
- Gaussian のプレビューとアニメーション：PlayCanvas Engine と PlayCanvas React
- 動画のエンコードと多重化：WebCodecs と Mediabunny
- ネイティブのパイプライン：FFmpeg / FFprobe、COLMAP、Brush
- プロセスツリーの管理：Windows は Job Object、Linux/macOS は Unix のプロセスグループ

## 🤝 コントリビューション

コントリビューションを歓迎します！

バグの修正、Linux/macOS への対応、UI の改善、
ドキュメント、Gaussian Splatting の新機能など、どんなことでもぜひ力を貸してください。

始めるには [CONTRIBUTING.md](CONTRIBUTING.md) を参照してください。

## ライセンス

### コード

OOOSplat のファーストパーティのコードと付属のドキュメントは、[Apache License 2.0](LICENSE) のもとで公開されています。著作権の情報は [NOTICE](NOTICE) を参照してください。

### サードパーティのコンポーネント

FFmpeg / FFprobe、COLMAP、Brush、PlayCanvas、Mediabunny は、引き続きそれぞれのライセンスに従い、OOOSplat と一緒に配布されるからといって Apache-2.0 のソフトウェアになるわけではありません。直接のコンポーネント、バージョン、入手元、ライセンスのファイルについては、[サードパーティの通知](licenses/THIRD_PARTY_NOTICES.txt)と[エンジンのマニフェスト](engines/manifest.json)を参照してください。この一覧は、Qt、Boost、Ceres などの推移的な依存関係を完全に監査したものとして示しているわけではありません。

### ブランド

Apache-2.0 は、「OOOSplat」という名前、ロゴ、アイコン、その他の視覚的な識別子を商標として使う許可を与えるものではありません。事実に即した言及、チュートリアル、スクリーンショット、改変していない配布、改変版の命名のルールについては、[OOOSplat の商標ポリシー](TRADEMARK_POLICY.md)を参照してください。

### 生成されたモデル

`final.ply` やその他の生成された出力は、OOOSplat を使ったというだけで、Apache、GPL、LGPL、その他の同梱のソフトウェアのライセンスに自動的に従うことにはなりません。この記述は、著作権の帰属を決めたり、入力やサードパーティの素材についての権利を与えたりするものではありません。完全な境界については[生成された出力](GENERATED_OUTPUTS.md)を参照してください。
