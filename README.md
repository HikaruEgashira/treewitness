# Treewitness

署名された検査結果を、マージやリリースの前に検証するツール。

検査をもう一度実行する代わりに、すでに実行された検査の結果を使えることがある。そのとき確かめたいのは、次の3つである。

- **どのソースの結果か。** 署名の対象が、いま扱っているコミットまたは Git ツリーと一致するか。
- **何に合格したか。** 必要な検査がすべて合格に含まれているか。
- **誰が言っているか。** 信頼できる CI が実行した結果か、本人の申告か。

Treewitness は [in-toto の Test Result](https://github.com/in-toto/attestation/blob/main/spec/predicates/test-result.md) に付いた [Sigstore](https://www.sigstore.dev/) の署名を読み、この3つを利用者のポリシーと照合する。使える結果がなければ失敗で終わらせず、「CI で検査を実行する」と答える。

記録ファイルをリポジトリにコミットする必要はない。rebase や並行したマージで記録が競合することもない。

## 使い方

> `verify` と新しい Action は v0.6.0 から使える。v0.6.0 はまだ公開していない。

信頼する署名者を `.github/treewitness.json` に書く。

```json
{
  "tests": ["unit", "lint"],
  "trustedCi": [
    { "workflow": ".github/workflows/ci.yml", "ref": "refs/heads/main", "event": "push" }
  ]
}
```

署名済みの結果を `attestations/` に置き、Action で確かめる。使える結果がないときだけ検査を実行する。

```yaml
- id: witness
  uses: HikaruEgashira/treewitness@v0.6.0
  with:
    attestations: attestations
- if: steps.witness.outputs.verified != 'true'
  run: make test
```

リリースの前のように、結果がなければ止めたい場所では `on-unverified: fail` を指定する。

[ポリシー、署名の作り方、出力](docs/verify.md)

## 既存の道具で足りるとき

Treewitness は署名を自分では検証せず、[cosign](https://github.com/sigstore/cosign) に任せる。次の場合は、Treewitness を入れずに既存の道具を直接使う方が簡単である。

| したいこと | 使うもの |
| --- | --- |
| ビルドした成果物の出所を確かめる | `gh attestation verify` |
| 1つの workflow が署名した、1つのコミットの結果を確かめる | `cosign verify-blob-attestation --digestAlg gitCommit --digest <SHA>` |
| 本人の申告だけで足りる | [gh-signoff](https://github.com/basecamp/gh-signoff) |

Treewitness が加えるのは、必要な検査名の照合、「信頼できる CI」と「本人の申告」の区別、検査を実行するかどうかの判断である。このどれも要らなければ、必要ない。

## わかることの限界

- 署名が示すのは、誰がその結果を申告したかである。`self-reported` の結果では、本人が検査を実行したかどうかまではわからない。
- `trusted-ci` の結果は、ポリシーに書いた workflow と ref を変更できる人を信頼することを前提にする。

## GitHub App を使っているリポジトリ

`.github/local-runs/quality` を照合する GitHub App は、登録済みのリポジトリのために動かし続ける。新しい機能は加えない。Action の `sha` 入力を使っている場合は、v0.6.0 へ上げる前に[移行の説明](docs/verify.md#v05-からの移行)を読む。App の仕様と運用は[ガイド](docs/guide.md)にある。

[リリース一覧](https://github.com/HikaruEgashira/treewitness/releases) · [MIT License](LICENSE)
