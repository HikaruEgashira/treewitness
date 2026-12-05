---
name: setup-treewitness
description: 公開 GitHub リポジトリに Treewitness を導入し、既存のローカル品質検査の記録を最初の GitHub Check で照合する。
---

# Treewitness の導入

完了条件は、対象リポジトリの デフォルトブランチ に到達したコミットで、公式 App の `Treewitness / local-quality` が成功すること。

1. **対象と履歴を確認する。** ホスト版の一般受付は公開リポジトリの デフォルトブランチ への push が対象。初回は first-parent の署名履歴をルートまで検証する。未署名の履歴や長い履歴で検証できない場合は、その原因を報告する。既存の履歴の書き換えや、ブランチ保護の緩和は導入手順に含めない。運営者が管理する trusted base とセルフホストの条件は[運用ガイド](../../docs/guide.md)を参照する。
2. **App を接続する。** [公式 GitHub App](https://github.com/apps/treewitness/installations/new) で対象リポジトリを選ぶ。組織の承認待ちなら、SDK の準備とローカル検査を先に進める。
3. **CLI を用意する。** 既存の `quality-v1` 記録コマンドも使える。新規導入では署名付きリリースから端末用の実行ファイルを取得し、ビルド証明を確認する。

   | 実行環境 | リリース資産 |
   | --- | --- |
   | macOS（Apple Silicon） | `treewitness-aarch64-apple-darwin` |
   | macOS（Intel） | `treewitness-x86_64-apple-darwin` |
   | Linux（x86-64） | `treewitness-x86_64-unknown-linux-musl` |

   次は Apple Silicon 用の例。他の環境では表の資産名に置き換える。ダウンロードと証明の検証に成功したら実行権限を付ける。

   ```sh
   gh release download v0.3.0 --repo HikaruEgashira/treewitness --pattern treewitness-aarch64-apple-darwin --dir tools
   gh attestation verify tools/treewitness-aarch64-apple-darwin --repo HikaruEgashira/treewitness
   install -m 755 tools/treewitness-aarch64-apple-darwin tools/treewitness
   ```

4. **検査を通してから記録する。** 対象リポジトリの開発手順から必須のテスト・lint・ビルドを特定する。候補コミットの SHA を固定し、そのクリーンな checkout で全項目を実行する。すべて成功した場合だけ、その SHA に対して SDK を実行し、出力を `.github/local-runs/quality` に保存する。保存先のディレクトリを作成し、`tools/treewitness --revision "$tested_sha" --output .github/local-runs/quality` を実行する。SDK の役割はダイジェストの計算で、テスト自体は呼び出し側が実行する。検査対象が変わったら再検査する。
5. **同じ SHA の Check Run を確認する。** 記録を署名付きコミットに含め、対象リポジトリの通常の PR・マージ手順に従う。マージで検査対象のツリーが変わった場合は、最新の候補で手順4を繰り返す。デフォルトブランチ 到達後、その push の SHA を使って確認する。

   ```sh
   gh api --paginate "repos/$owner/$repo/commits/$sha/check-runs?per_page=100" |
     jq -se --arg sha "$sha" '[.[].check_runs[] | select(.head_sha == $sha and .app.id == 6070083 and .name == "Treewitness / local-quality")] | max_by(.id) | .status == "completed" and .conclusion == "success"'
   ```

既存の CI から移行する場合は、同じ SHA で既存ゲートと App の成功を確認してから切り替える。通常の PR head にも発行されるチェックだと仮定して、マージ前の必須チェックに追加しない。
