# 署名された検査結果の検証

## 判断の流れ

`treewitness verify` は、指定したディレクトリの直下にある `*.json` を順に調べ、最初に条件を満たした1つを採用する。条件は次のすべてである。

1. in-toto Statement v1 を DSSE で包んだ Sigstore bundle である。
2. `predicateType` が `https://in-toto.io/attestation/test-result/v0.1` である。
3. `subject` に対象の `gitCommit` または `gitTree` がある。
4. `result` が `PASSED` で、`failedTests` が空で、ポリシーの `tests` がすべて `passedTests` にある。
5. ポリシーが認める署名者の署名を、cosign が確かめた。

| 終了コード | 意味 |
| --- | --- |
| 0 | 検証できた。`level` に `trusted-ci` または `self-reported` が入る |
| 3 | 使える結果がない。`reasons` に理由が入る。CI で検査を実行する |
| 1 | ポリシーが読めない、cosign がないなど、判断そのものができない |
| 2 | 引数の誤り |

Sigstore に接続できないときも 3 になる。障害の間は検査を実行する側に倒れる。

## ポリシー

```json
{
  "tests": ["unit"],
  "subject": "tree",
  "trustedCi": [
    { "workflow": "example/ci/.github/workflows/test.yml", "ref": "refs/heads/main" }
  ],
  "selfReported": [
    { "identity": "dev@example.com", "issuer": "https://github.com/login/oauth" }
  ]
}
```

- `tests`: 合格していなければならない検査名。1つ以上必要である。
- `subject`: `commit` (既定) はコミットを、`tree` は内容だけを照合する。`tree` なら、squash や rebase で SHA が変わっても、ツリーが同じ間は結果を使える。コミットの署名や履歴を調べる検査には `commit` を使う。
- `trustedCi`: GitHub Actions の workflow。`.github/` で始まるパスは検査対象のリポジトリのもの、`owner/repo/.github/...` は再利用可能な workflow を指す。`ref` は完全な名前で書く。どちらの場合も、検査対象のリポジトリで実行された署名だけを認める。`subject` が `commit` なら、その実行の SHA も対象のコミットに固定する。
- `selfReported`: 人の署名。書かなければ、本人の申告は認めない。

知らない項目があるとエラーになる。制限の書き間違いが無視されることはない。

`ref` には、レビューを通った変更だけが届く保護ブランチを書く。pull request の中で workflow を変更できる人は、`refs/pull/<番号>/merge` の署名も自由に作れるためである。pull request で得た結果を `trusted-ci` として使うには、保護ブランチの再利用可能な workflow に署名させ、検査するコードと署名を別のジョブに分ける。

ポリシーのファイルも、候補の変更で書き換えられる。それが問題になる場所では、保護ブランチの版を取り出して `policy` に渡す。

## 結果に署名する

署名には cosign 3 を使う。`id-token: write` を持つジョブで、検査の成功後に実行する。

```sh
jq -n --arg commit "$(git rev-parse HEAD)" --arg tree "$(git rev-parse 'HEAD^{tree}')" '{
  _type: "https://in-toto.io/Statement/v1",
  subject: [{name: "git", digest: {gitCommit: $commit, gitTree: $tree}}],
  predicateType: "https://in-toto.io/attestation/test-result/v0.1",
  predicate: {result: "PASSED", configuration: [], passedTests: ["unit"]}
}' > statement.json
mkdir -p attestations
cosign attest-blob --yes --statement statement.json --bundle attestations/unit.json
```

人が手元で実行すると、ブラウザーでのログインを経て `self-reported` として使える署名になる。Sigstore の公開ログには、署名者のメールアドレスまたは workflow の名前が残る。

bundle の受け渡しは Treewitness の範囲外である。GitHub Actions の artifact など、都合のよい場所に置く。内容は署名で確かめるため、置き場所を信頼する必要はない。

## Action

| 入力 | 既定値 | 意味 |
| --- | --- | --- |
| `attestations` | (必須) | bundle のディレクトリ。存在しなければ「結果なし」として扱う |
| `policy` | `.github/treewitness.json` | ポリシーのファイル |
| `commit` | `github.sha` | 対象のコミット。checkout したリポジトリに必要である |
| `on-unverified` | `run-ci` | `run-ci` は `verified=false` を出して成功する。`fail` はジョブを止める |
| `binary` | (空) | リリースの代わりに使う実行ファイル |

出力は `verified`、`level`、`result` (CLI の JSON) である。対応する runner は Linux x86-64 と macOS である。

## v0.5 からの移行

v0.6.0 で変わるのは、Action の入力だけである。タグや SHA で固定している workflow は、版を上げるまで変わらない。

| v0.5 まで | v0.6.0 から |
| --- | --- |
| `uses: HikaruEgashira/treewitness@v0.5.0` と `sha` | `uses: HikaruEgashira/treewitness/app-gate@v0.6.0` と `sha` |
| `treewitness --revision HEAD --output ...` | 変更なし |
| App の `Treewitness` チェック | 変更なし |

App から署名の検証へ移るときは、次の順で進める。

1. CI の検査の後で結果に署名し、bundle を保存する。
2. ポリシーと Action を加え、App のチェックと同じコミットで結果を比べる。
3. 必須チェックを、新しい Action を実行するジョブに切り替える。
4. `.github/local-runs/quality` と、それを書く手順を消す。
