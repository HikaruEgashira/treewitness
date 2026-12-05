---
name: setup-treewitness
description: 公開 GitHub リポジトリに Treewitness を導入し、既存のローカル品質検査の記録を最初の GitHub Check で照合する。
---

# Treewitness の導入

完了条件は、対象リポジトリの `main` に到達したコミットで、公式 App の `Treewitness / local-quality` が成功すること。

1. **対象と履歴を確認する。** ホスト版の一般受付は公開リポジトリの `main` への push が対象。初回は first-parent の署名履歴をルートまで検証する。未署名の履歴や長い履歴で検証できない場合は、その原因を報告する。既存の履歴の書き換えや、ブランチ保護の緩和は導入手順に含めない。運営者が管理する trusted base とセルフホストの条件は[運用ガイド](../../docs/guide.md)を参照する。
2. **App を接続する。** [公式 GitHub App](https://github.com/apps/treewitness/installations/new) で対象リポジトリを選ぶ。組織の承認待ちなら、SDK の準備とローカル検査を先に進める。
3. **SDK を用意する。** Python 3.11 以上を使う。対応する既存の `quality-v1` 記録コマンドがあれば再利用する。新規導入では、次の例で同一の immutable release から core と SDK を取得する。仮想環境は対象リポジトリの外に作る。

   ```sh
   set -eu
   tools_dir=$(mktemp -d)
   gh release download v0.2.1 --repo HikaruEgashira/treewitness --dir "$tools_dir"
   (cd "$tools_dir" && shasum -a 256 -c SHA256SUMS)
   python3 -m venv "$tools_dir/venv"
   "$tools_dir/venv/bin/python" -m pip install --no-index --find-links="$tools_dir" treewitness-sdk==0.2.1
   ```

4. **検査を通してから記録する。** 対象リポジトリの開発手順から必須のテスト・lint・ビルドを特定する。候補コミットの SHA を固定し、そのクリーンな checkout で全項目を実行する。すべて成功した場合だけ、その SHA に対して SDK を実行し、出力を `.github/local-runs/quality` に保存する。例は `"$tools_dir/venv/bin/treewitness" --revision "$tested_sha"`。SDK の役割はダイジェストの計算で、テスト自体は呼び出し側が実行する。検査対象が変わったら再検査する。
5. **同じ SHA の Check Run を確認する。** 記録を署名付きコミットに含め、対象リポジトリの通常の PR・マージ手順に従う。マージで検査対象のツリーが変わった場合は、最新の候補で手順4を繰り返す。`main` 到達後、その push の SHA を使って確認する。

   ```sh
   gh api --paginate "repos/$owner/$repo/commits/$sha/check-runs?per_page=100" |
     jq -se --arg sha "$sha" '[.[].check_runs[] | select(.head_sha == $sha and .app.id == 6070083 and .name == "Treewitness / local-quality")] | max_by(.id) | .status == "completed" and .conclusion == "success"'
   ```

既存の CI から移行する場合は、同じ SHA で既存ゲートと App の成功を確認してから切り替える。通常の PR head にも発行されるチェックだと仮定して、マージ前の必須チェックに追加しない。
