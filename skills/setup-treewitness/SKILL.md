---
name: setup-treewitness
description: Treewitness の GitHub App を使うと決めた公開 GitHub リポジトリで、ローカル品質検査の記録を最初の GitHub Check で照合する。
---

# Treewitness GitHub App の導入

App と記録ファイルは既存の利用者のために残している。新しく導入する場合は、先に[署名された検査結果の検証](../../docs/verify.md)を検討する。

完了条件は、対象リポジトリの デフォルトブランチ に到達したコミットで、公式 App の `Treewitness` が成功すること。

1. **対象と履歴を確認する。** ホスト版の一般受付は公開リポジトリのブランチへの push が対象で、作業ブランチも含む。App の接続時はデフォルトブランチの先頭を検証する。初回は first-parent の署名履歴をルートまで検証する。未署名の履歴や長い履歴で検証できない場合は、その原因を報告する。既存の履歴の書き換えや、ブランチ保護の緩和は導入手順に含めない。運営者が管理する trusted base とセルフホストの条件は[運用ガイド](../../docs/guide.md)を参照する。
2. **App を接続する。** [公式 GitHub App](https://github.com/apps/treewitness/installations/new) で対象リポジトリを選ぶ。組織の承認待ちなら、SDK の準備とローカル検査を先に進める。
3. **CLI を用意する。** [aqua](https://aquaproj.github.io/) で署名付きリリースを取得する。チェックサムとビルド証明は aqua が検証する。`tools/treewitness` の代わりに `treewitness` を使う。

   ```yaml
   # aqua.yaml
   registries:
     - name: treewitness
       type: github_content
       repo_owner: HikaruEgashira
       repo_name: treewitness
       ref: v0.5.0
       path: registry.yaml
   packages:
     - name: HikaruEgashira/treewitness@v0.5.0
       registry: treewitness
   ```

4. **検査を通してから記録する。** 対象リポジトリの開発手順から必須のテスト・lint・ビルドを特定する。候補コミットの SHA を固定し、そのクリーンな checkout で全項目を実行する。すべて成功した場合だけ、その SHA に対して SDK を実行し、出力を `.github/local-runs/quality` に保存する。保存先のディレクトリを作成し、`treewitness --revision "$tested_sha" --output .github/local-runs/quality` を実行する。SDK の役割はダイジェストの計算で、テスト自体は呼び出し側が実行する。検査対象が変わったら再検査する。
5. **同じ SHA の Check Run を確認する。** 記録を署名付きコミットに含め、対象リポジトリの通常の PR・マージ手順に従う。マージで検査対象のツリーが変わった場合は、最新の候補で手順4を繰り返す。デフォルトブランチ 到達後、その push の SHA を使って確認する。

   ```sh
   gh api --paginate "repos/$owner/$repo/commits/$sha/check-runs?filter=all&per_page=100" |
     jq -se --arg sha "$sha" '[.[].check_runs[] | select(.head_sha == $sha and .app.id == 6070083 and .name == "Treewitness")] | max_by(.id) | .status == "completed" and .conclusion == "success"'
   ```

既存の CI から移行する場合は、同じ SHA で既存ゲートと App の成功を確認してから切り替える。同じリポジトリのブランチから出した PR の head には push 時に発行されるが、fork から出した PR の head には発行されない。マージ前の必須チェックには、対象リポジトリの PR head で発行を確認してから追加する。
