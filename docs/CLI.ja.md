# qzt CLI リファレンス (公開pre.8・QZT形式v0.1)

このページはcontextを含む公開 `v0.1.0-pre.8` CLIと自動化向け契約を説明します。
構築予算の `--max-build-*` はpre.7で公開されました。pre.6以前の公開binaryには
存在しません。
product sourceは `858d5eeb097ce240a211ca498d88533c71a5b3f4` です。
[実Release検証](releases/v0.1.0-pre.8-published.md)が全4 native targetで成功しました。
[固定version導入手順](../README.ja.md#install--インストール)を利用してください。
`v0.1`はCLI配布versionではなくcontainer形式です。
掲載例は[例の再現方法](#例の再現方法)のfixtureを使います。

English: [CLI.md](CLI.md)

## 安定性契約

### 終了コード

v0.1では次の意味を固定します。

| code | 意味 |
|---:|---|
| `0` | 成功。`verify`では指定レベルの検証成功。 |
| `1` | 実行失敗。読めない/破損した入力、検証失敗、文書なし、I/O失敗など。 |
| `2` | 使用法エラー。未知option、引数不足、不正なoption値。 |

### 機械可読出力

- 明示的な`--format json`が自動化用interfaceです。
- JSON key追加は後方互換です。削除、改名、JSON型または文書化された意味の
  変更はbreaking changeです。consumerは未知keyを無視してください。
- object key順と空白は安定ではありません。ただし`attest`の正準byte列は例外です。
- integerは正確です。浮動小数の表記/精度、`query_time_ms`などの時間値は非安定です。
- textは人間向けです。既存先頭行は可能な限り維持しますが、行を追加できます。
  JSONがある出力をtext parsingしないでください。

### stdoutとstderr

- 成功データはstdout、または`-o`で選んだfileへ出します。
- 使用法エラーと通常の実行エラーはstderrへ出します。
- warningと不完全検索通知はJSON modeでもstderrへ出し、stdoutのJSONを汚しません。
- `verify --format json`の検証失敗だけは例外で、`{"ok":false,...}`を
  stdoutへ1 object出し、stderrは空、終了codeは`1`です。
- `attest`は検証成功まで何も書きません。検証失敗時stdoutは空です。stdoutの
  I/O失敗はstderrへ報告して終了`1`ですが、streamが受理済みのbyteは取り消せず、
  部分出力が残る可能性があります。
- 現在progress出力はありません。将来追加する場合もstderrだけを使用します。

### search・context・verifyの結果判定

最初に終了状態、次にreportの保証範囲を確認します。終了`0`は依頼した処理の成功です。
検索の網羅性、contextの完全な取得、deep検証は、それぞれ独立した保証です。

| 観測結果 | 保証すること | 保証しないこと |
|---|---|---|
| Search hitの`source=verified_original_bytes` | 返したhitが原文byteでqueryのtoken/ngram条件を満たす。 | 全hitを返したこと、full queryが同じdocument内にあること。 |
| `capped=true`と名前付き`stop_reason` | 設定上限で停止した。`hits=[]`でも同じ。 | 後続hitの不存在。結果上限に達しても、追加hitがあるとは証明しない。 |
| `incomplete_reason`がnull以外 | query/indexが完全な回答を供給できない。理由を確認する。 | capなし・0件でも、原文に存在しないという判定。 |
| `capped=false`、理由null、`hits=[]` | 今回のindex/query処理がverified hitを返さなかった。 | 原文での不存在。`index_coverage_verified=false`なら網羅性はunknown。 |
| `index_complete_declared=true` | indexが完全性を宣言している。 | 網羅性の検証。checksum/source bindingはpostingの完全性を証明しない。 |
| Contextの`before.stop`または`after.stop`が`budget`、excerptのfragment flagがtrue | 制限内のbyteを返した。該当端は行の途中で切れている可能性がある。 | 要求した全context行、excerpt外のbyte。両側のstopとfragment flagをそれぞれ確認する。 |
| Contextのstopが`scope_boundary` | 選択したdocument/containerのscope境界に到達した。 | scope外のcontext。document境界は物理行を分断し得る。 |
| Context mappingが`ambiguous`、`cross_document`、`unmapped`、`no_document_index` | hitを一意に帰属できず、container scopeを使う。 | 一意なdocument所有。`unique`もdocument checksumやsearch queryの検証ではない。 |
| Verifyの`ok=true` | 要求した`level`と報告counter/statusの範囲だけ検証成功。 | quick/normalでのdeep保証、QZI検証、検索網羅性、外部provenance。 |
| 終了`1`：破損QZTまたは拒否されたQZI | 要求した処理は失敗。成功search/context reportは出さない。 | 0件という判定。coreの`verify`はQZIを読まず、sidecarだけの破損なら成功し得る。 |

自動化では出力を採用する前に終了コードを確認し、必要なfieldとJSON型を要求します。
必要な保証に関するfield欠落・未知のstatus値は、保証済みとして扱いません。
互換性のため未知の*key*は無視しますが、未知の状態を検証成功と解釈してはいけません。
coverage fieldの欠落も網羅性の証拠にはなりません。stderr warningの有無を判定に
使わないでください。capやcoverage unknownはwarningなしで終了`0`になり得ます。

Searchではverified hitを網羅性と独立して扱い、`capped`/`stop_reason`、
`incomplete_reason`、`index_coverage_verified`を確認します。現在、原文での不存在を
網羅的に証明するCLI reportはありません。Contextではmapping/scope、両側のstopと
fragment flagを確認し、正確なbyteは表示文ではなく`excerpt.bytes_hex`から復元します。
両stopが`complete`でも保証は選択scopeで要求したcontextだけであり、`verification`も
明記した処理だけです。Verifyでは要求levelの`ok=true`とcounter/statusを確認します。
optional checksum/indexの`absent`は検証済みではありません。失敗JSON（`ok:false`）を
stdoutへ出す`verify --format json`の例外は、上のstdout/stderr契約に従います。

### file出力の保護

`pack`、`pack-docs`、`export`、`doc`、`sidecar-rebuild`は、パスで指定した入力と
同じfileを出力先に指定すると書込み前に拒否します。入力側のlinkをたどり、
filesystem上の同一性（Unixはdevice/inode、Windowsはvolume/file ID）を比較するため、
相対/絶対path、hard link、case-insensitive filesystemの大文字小文字違いも対象です。
出力先がsymlinkなら、dangling symlinkも含め、参照先にかかわらず拒否します。

**標準入力の注意点**　公開済みのpre.8では `qzt pack - -o archive.qzt < input.log`
の入力ファイルを照合しません。必ず別の出力先を指定してください。開発版では、標準入力へ
直接リダイレクトした通常ファイルとそのハードリンクも保護します。どちらの版でも
パイプの上流にあるファイルの同一性は確認できません。

これらのcommandは出力先と同じdirectoryに一意な一時fileを作り、既存出力の
modeとアクセスACLを引き継ぎます。書込み・検証・flush・file syncに成功してから
置換します。Windowsで既存出力にreadonly属性がある場合は、一時file作成前に
明確なエラーで拒否し、内容・readonly属性・DACLを変更しません。書込み可能な
既存出力の置換と新規出力は通常どおり実行します。
置換前の失敗では入力と既存出力は変わらず、新規出力の完成名に部分fileは残りません。
一時fileの清掃にも失敗した場合は、主エラーと残った一時pathを両方stderrに出します。
置換失敗はexit `1`で結果の確認を求めます。**置換後**のdirectory永続化確認が
失敗した場合もexit `1`で「置換済み・永続化未確認」を明示します。この場合、
既存出力が保全されたと解釈してはいけません。

アクセスACLはmacOSでは`fcopyfile`、Linuxでは`system.posix_acl_access`、
Windowsでは既存出力のsecurity descriptorからDACLを複製します。複製できない
場合は置換しません。owner、その他の拡張属性、filesystem固有のsecurity labelは
引き継ぎ対象外です。macOS/Linuxは同一directory内のrename後、親directoryを`sync_all`します。
Windowsは同一directory内で`MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`を使います。
Windowsに移植可能な独立したdirectory syncはありません。APIの成功は置換完了を示しますが、
`WRITE_THROUGH`の明示的なflush保証はcopy/delete経路に関するもので、今回の同一volume内の
renameには適用を証明できません。Windowsで成功してもdirectory entryの障害時永続性は未確認です。
filesystemやnetwork mountの種類を問わない停電耐性は保証せず、
操作中の他processによるpath変更は対象外です。stdoutはstreamであり、失敗前に
受理されたbyteは取り消せません。

## コマンド

### `qzt help`, `qzt --help`, `qzt version`, `qzt --version`

`help`, `-h`, `--help`はtop-level helpを表示して終了`0`です。`-V`と
`--version`、および`version` commandは`qzt <version>`を表示して終了`0`です。

コマンドのヘルプは `qzt help <COMMAND>` または `qzt <COMMAND> --help` で表示します。
公開pre.8は `--help` と `-h` を引数のどこに指定してもヘルプを表示します。
pre.8以降の開発版では、コマンド直後に指定した場合だけヘルプを表示します。
例えば `qzt search data.qzt --help` はそのトークンを検索し、`qzt doc bundle.qzt -h` は
文書ID `-h` を読み出します。

### `qzt pack <INPUT|-> -o <OUTPUT> [OPTIONS]`

1つのUTF-8 byte streamを固定します。optionは`INPUT`の前後どちらにも指定できます。

| option | 意味と既定値 |
|---|---|
| `-o, --output <PATH>` | 必須のQZT出力path。 |
| `--profile <PROFILE>` | `minimal`、`core`（既定）、`log`、`archive`。`memory` は `pack-docs` で指定。 |
| `--chunk-size <BYTES>` | 目標chunk size。既定4 MiB。 |
| `--max-chunk-size <BYTES>` | 最大chunk size。既定16 MiB。 |
| `--zstd-level <LEVEL>` | zstd level。既定`0`（library default）。 |
| `--checksum blake3` | 受理する唯一のchecksum値。 |
| `--dict none` | 唯一のdictionary mode。CLI dictionary書込は未実装。 |
| `--dense-line-index on\|off` | 既定off。 |
| `-h, --help` | command help。 |

`-`によるstdinはprofile `core`、Dense off、file出力必須のstreaming pathだけで
使えます。seekでoffsetをpatchするためQZTのstdout出力はできません。このpathは
file入力も64 KiBずつ読み、同じdirectoryの一意な一時fileからatomic renameで確定します。
peak memoryはchunk bufferに加えて`O(chunk_count)`のchunk metadataを含み、小さいchunk
設定ほどmetadataが増えます。その他の対応設定では入力全体をメモリへ読みます。
`qzt pack --profile memory` は必要な Document Index を作れません。
公開pre.8ではファイルを読み込んだ後に終了コード `1` で失敗します。
pre.8以降の開発版では入力を読む前に終了コード `2` で拒否します。
ファイルには `qzt pack-docs --profile memory`、標準入力には `--profile core` を使います。
chunk設定、生成index、document metadataがdefault Readerの上限を超える場合は
packをエラーにします。streaming Writerには空のrandom-access一時fileを渡します。
generic APIは非空sinkを書込み前に拒否し、途中の書込み・flush失敗では部分出力が
残り得ます。CLIはその一時出力を廃棄し、既存の出力先を保全します。generic sinkの
flush成功は停電時の永続化保証ではなく、CLI側で別途file syncと置換を行います。

```sh
journalctl --since today | qzt pack - -o today.qzt
```

### `qzt pack-docs <INPUT>... -o <OUTPUT> [OPTIONS]`

指定順でfileを連結し、検証可能なDocument Indexを作ります。stdin非対応です。
文書IDは`<prefix><basename>`で、重複不可です。`pack` のオプションに加えて
`--profile memory` と `--doc-id-prefix <PREFIX>` が使えます。全入力を先に読むため、総入力sizeに比例する
memoryを使います。memory profileの暗黙既定は目標256 KiB/最大2 MiBです。
明示値が優先され、Dense自動生成は2048行以上（`on|off`で強制可能）です。

```sh
qzt pack-docs alpha.txt beta.txt --doc-id-prefix demo/ -o evidence.qzt
```

### `qzt info <FILE> [--format text|json]`

構造metadataを表示します。既定text。JSON fieldは次のとおりです。

| field | 型 | 意味 |
|---|---|---|
| `format` | string | `qzt-0.1`。 |
| `container_id` | string | 16-byte IDのlowercase hex 32文字。 |
| `profile` | string | 保存されたprofile宣言。 |
| `original_size`, `compressed_size` | integer | 原文と最終containerのbyte数。 |
| `original_checksum` | object | `algorithm`とlowercase hex `value`。 |
| `newline_mode` | string | `none|lf|crlf|mixed`。 |
| `chunk_count`, `line_count` | integer | 保存された件数。 |
| `zstd_level` | integer | writer設定。 |
| `target_chunk_size`, `max_chunk_size` | integer | byte単位writer設定。 |
| `dense_line_index`, `document_index` | boolean | optional block宣言。 |
| `document_count` | integer | Document Indexなしなら0。 |

### `qzt export <FILE> [-o <OUTPUT>]`

全原文byteをstdout、またはatomicに置換する出力fileへstreamします。open時にcontainer
構造を検査し、復号時に各chunkの圧縮済み/復号済みchecksumを検証します。container全体の
prefix checksumと原文全体checksumは検証しないため、証跡export前には
`qzt verify <FILE> --deep`を実行してください。

### `qzt range <FILE> --bytes A:B|--lines A:B`

- `--bytes A:B`は0-based半開区間`[A, B)`。
- `--lines A:B` は1始まりで両端を含む区間 `[A, B]` です。pre.8以降の開発版では
  対象チャンクをそれぞれ最大1回展開し、元の改行を保ったまま選択範囲をメモリに保持します。
- `A <= B`、lineの`A`は1以上。選択した原文byteをstdoutへ出します。

```text
$ qzt range evidence.qzt --bytes 0:15
alpha evidence
$ qzt range evidence.qzt --lines 2:3
shared token
beta evidence
```

### `qzt line <FILE> <LINE> [--zero-based]`

保存された改行を含む1行を読みます。既定1-based、`--zero-based`で0-basedです。

### `qzt docs <FILE> [--format text|json]`

Document Index entryを一覧します。Indexなしは終了`1`。JSONは
`{"documents":[...]}`で、各文書に`doc_id`, `logical_offset`, `byte_length`,
1-based `first_line`, `line_count`, checksumの`algorithm`とlowercase hex
`value`があります。

### `qzt doc <FILE> <DOC_ID> [-o <OUTPUT>] [--no-verify]`

1文書を抽出します。既定ではentry checksumを検証してfail closedします。
`--no-verify`はその文書checksumだけを省略する診断用optionです。`-o`なしはstdout。

### `qzt search <FILE> <QUERY> [OPTIONS]`

検証済み原文UTF-8を検索します。

**pre.8以降の開発版での変更**　次の検索診断とContextの照合機能は、公開済みの
pre.8には含まれません。

- 日本語や英語との混在文字列をそのまま検索する場合は、まず
  `qzt search evidence.qzt '障害' --index ngram --ngram 2 --format json`
  を試してください。幅はUnicodeスカラー値の個数です。各行の末尾のLFも検索できます。
  複数行の検索では、最長の行断片のキーから候補を絞り、CRやLFを含めた
  検索文字列全体を原文と照合します。全断片が幅 `n` 未満でも、完全と宣言された
  1行1レコードの索引なら、候補数・作業量の上限内で行境界を利用できます。
  行をまとめた索引で `query_shorter_than_ngram_n` が返るときは幅を小さく
  してください。単一行の検索には引き続き `n` 文字以上必要です。
- `--query <QUERY>` を繰り返すと先頭を含む最大64件で同じファイルと索引を
  再利用します。上限は検索ごとに適用し、JSONは入力順に1行1件で返します。
  一括出力は合計16 MiBまで保持し、検索エラーや超過時は標準出力を空にします。
- `--context <N>` で先頭N件（検索ごとに1〜5件）の抜粋をヒット順に追加します。
  JSONは `contexts` 配列、テキストは末尾に表示します。抜粋は同じファイルを
  開いたまま、各回独立の `context` 既定値（前後各2行など）で読みます。
  検索の計測値には抜粋取得を含めません。取得エラー時はコマンドが失敗します。
  このオプションを省くと従来と同じ形式です。

  `qzt search evidence.qzt timeout --query retry --sidecar evidence.qzi --context 1 --format json`

- 検索結果の `source_footer_checksum` は16進64桁です。座標とともに
  `context --expect-footer-checksum` に渡すと、原本を照合できます。
- token検索の対象はASCII英数字と `_`、`-` です。JSONの `token_keys` には検索に必要な
  キーを、索引にないものも含めて小文字化・重複除去し、昇順で出します。ngramでは空配列です。
  token検索で非ASCII文字を除外すると `ignored_non_ascii=true` になり、stderrに警告します。
  `障害 RuntimeError` の検索で一致を確認するのは `runtimeerror` だけです。
- `--sidecar` 使用時はQZIの方式と幅を使います。明示した `--index` や `--ngram` が矛盾する場合、
  tokenに幅を指定した場合、構築専用の `--max-line-bytes` や `--max-build-*` を併用した場合は
  終了コード `2` です。sidecarなしで `--ngram` を指定する場合は `--index ngram` が必要です。
- `search --format json` が名前付きの上限超過で失敗した場合は終了コード `1`、stdoutは空です。
  stderrには `{"error":"resource_limit_exceeded","phase":"index_build","limit":"max_build_postings","configured":8000000,"requested":8000001}`
  のように1つのJSONを返します。処理段階は `index_build`、`query`、`posting_read`、
  `posting_intersection`、`batch_output` です。`requested` は超過した時点で必要な値で、完了までにさらに
  増える場合があります。途中打ち切りの結果は引き続き `capped` で判別できます。
  text出力と `sidecar-rebuild` のエラーにも対象のオプション名を表示します。
- `search` と `inspect-sidecar` はQZIの原本不一致、QZI自体の異常、QZTの読み取りエラーを
  区別します。組み合わせとQZTの検証結果を確認し、古いQZIは検証済みの原本から再構築してください。

| option | 意味と既定値 |
|---|---|
| `--index token\|ngram` | memory上raw index。既定`token`。 |
| `--ngram <N>` | n-gram scalar幅。既定3、正数。 |
| `--sidecar <PATH>` | memory構築せず既存QZIを使う。 |
| `--max-query-bytes <N|NKiB|NMiB|NGiB>` | queryのUTF-8 byte数。sidecarなしのindex構築前に確認。既定4 KiB。 |
| `--max-query-terms <N>` | 重複除去後のtoken/ngram key数。既定256。 |
| `--max-posting-bytes <N|NKiB|NMiB|NGiB>` | queryで扱う実際の符号化posting byte数。既定128 MiB。 |
| `--max-posting-ids <N>` | 選択したposting ID総数。既定10,000,000。 |
| `--max-posting-work <N>` | IDコピー・比較・交差結果への追加の総数。既定20,000,000。 |
| `--max-candidates <N>` | candidate granule。既定10000。 |
| `--max-decoded-bytes <N|NKiB|NMiB|NGiB>` | 検証するlogical候補byteと隣接token境界byte。既定256 MiB。 |
| `--max-physical-decoded-bytes <N|NKiB|NMiB|NGiB>` | 物理的に展開する完全chunkのbyte数。既定256 MiB。 |
| `--max-physical-decoded-chunks <N>` | chunk展開回数。既定10,000。 |
| `--max-line-bytes <N|NKiB|NMiB|NGiB>` | sidecarなしのindex構築時の行byte数。既定16 MiB。 |
| `--max-build-granules <N>` | pre.7: 構築する行granule数。既定1,000,000。 |
| `--max-build-keys <N>` | pre.7: distinct key数。既定262,144。 |
| `--max-build-postings <N>` | pre.7: 重複排除したkey/行pair総数。既定8,000,000。 |
| `--max-build-key-bytes <N|NKiB|NMiB|NGiB>` | pre.7: distinct keyの保持byte総数。既定16 MiB。 |
| `--max-build-encoded-bytes <N|NKiB|NMiB|NGiB>` | pre.7: transient posting+skip、またはQZI data sectionsの合計。各phase独立、既定128 MiB。 |
| `--max-results <N>` | 結果上限。既定10,000。 |
| `--format text\|json` | 既定text。 |

byte suffixは大文字小文字を区別します。0は該当単位の作業を許しません。
query・posting・index構築の超過は成功reportを出さずexit `1`です。
pre.7の構築optionはtoken/ngramの両方に適用します。`--sidecar`との併用は
構築がないため副作用前のexit `2`です。0は該当単位を許さず、境界はinclusive。
保持数/byteの増加とencodingより前に拒否し、部分indexへfallbackしません。
既定予算で以前受理した入力を拒否する場合があります。Vec容量・BTree/allocator・
Reader decoded chunk・line carry・token scratch・QZI header/manifest・全RSSはこの予算の
対象外です。[構築契約](QZT_v0.1_Memory_Guarantees.md#index-construction-admission-pre7)を確認してください。
candidate・logical/physical decode・結果上限は検証済みhitだけを含む理由付きcapです。
課金単位と判定位置は[budget表](QZT_v0.1_Memory_Guarantees.md#search-and-index-build-budgets)を参照してください。

QZI 検索では、取得した granule の範囲を紐づく QZT Chunk Table に照合してから
候補 chunk 数や hit 座標に使用します。file-backed 検索が候補上限で granule
取得前に終了した場合、`candidate_chunks` は `0` で、未読 record は未検証です。

JSON top-levelは`hits` array、`metrics` object、`capped` boolean、
`stop_reason` string/null、`index_complete_declared` boolean、
`index_coverage_verified` boolean、`incomplete_reason` string/nullです。hitは`logical_offset`, `byte_length`,
`chunk_start`, `chunk_end`, `source` (`verified_original_bytes`)を持ちます。
metricsは`query`, `index_kind`, `posting_granularity`, `index_size_bytes`,
`source_size_bytes`, `index_size_ratio`, `term_lookups`, `posting_bytes_read`,
`candidate_granules`, `candidate_chunks`, `decoded_bytes`,
`physical_decoded_bytes`, `physical_decoded_chunks`, `verified_matches`, `query_time_ms`です。

textのmetricsにも両index fieldと同じ`stop_reason`を出します（理由がなければ`none`）。
`index_complete_declared`はmemory indexのflagまたはQZI manifestの宣言で、
原文の網羅性の証明ではありません。`index_coverage_verified`は現在falseです。
`complete=true`や通常の0件でも同じです。section checksumとsource bindingでは
全一致箇所にpostingがあるとは証明できません。`source=verified_original_bytes`は
返したhitだけの保証です。token hitでは全query tokenが原文の同じ行にあり、必要なら
granule外側のbyteも読んでtoken境界を検証します。このbyteはlogical/physical
decode予算に計上します。
`capped=true`は理由を持ち、capによる0件と通常の0件を区別できます。
一時的なn-gram indexの`posting_bytes_read`はplannerの推定値で、実処理予算の計数値ではありません。

`incomplete_reason`は現在`query_shorter_than_ngram_n`,
`query_has_no_indexable_tokens`, `missing_required_key_in_incomplete_index`です。
null以外なら、空/部分結果を完全な否定結果として解釈してはいけません。
理由がnullでcapがなくても、未検証のindexから不存在は証明できません。
結果上限は到達時に停止し、その先にhitがあるかは分かりません。

### `qzt context <FILE> --offset <N> --length <N> [OPTIONS]`

`search --format json`の1 hitの`logical_offset`と
`byte_length`をそのまま`--offset`と`--length`へ渡します。このread-only操作には
QZTと指定座標・設定だけが必要です。

```sh
qzt context evidence.qzt --offset 65344 --length 28 --before 2 --after 2 --format json
```

**pre.8以降の開発版**では、検索JSONの最上位とtextのmetricsに
`source_footer_checksum` が含まれます。同じ検索結果の座標と一緒に、この16進64桁を
`--expect-footer-checksum <HEX>` に渡すと、抜粋を読む前に開いたQZTのFooter Payloadの
BLAKE3チェックサムと照合します。形式不正は終了コード `2`、不一致は `1` で、どちらも
stdoutは空です。省略時は座標と原本を照合しません。照合に成功しても原本の来歴やファイル全体、
検索条件は検証されず、`search_query_verified` はfalseのままです。

座標は0始まりbyte、範囲は半開区間です。長さは正数。引数不正・加算overflowは
exit `2`、QZT範囲外・破損・資源不足はexit `1`。成功結果にはhitの全byteを含めます。
`unique`はhit全体を含む交差文書が一つだけの状態で、文書ID・文書内hit範囲を返し、
contextを文書内に限定します。`ambiguous`は完全包含文書と別の交差文書がある状態、
`cross_document`は交差文書はあるが完全包含なし、`unmapped`は交差なし、
`no_document_index`はIndexなしです。これらは全体hit座標を保持し、
`document=null`、scopeを`container`と明記し、該当する交差候補を列挙します。
空文書に正の長さのhitは帰属させず、Index記録範囲は原文全体長に照合します。

hitの最初・最後のbyteが属するLF区切り行をすべて含め、前後をscope内で最大N行
返します（`--before`/`--after`、既定各2・最大各1000）。複数行hit・CRLF・
末尾改行なしでもbyteを変えません。文書境界が全体の物理行を切る場合はscopeと
返却byte範囲で分かります。`before`/`after`は要求・表示行数と
`complete`/`scope_boundary`/`budget`を返します。予算で端の行が切れたら
`leading_fragment`/`trailing_fragment`を示します。fragmentは選択scope内の
表示状態で、文書外の未読byteは判定しません。Document Indexの行metadataは
原文行座標の計算に使いません。
探索開始位置の直前byteが予算内で読めない場合は、境界が不明なため
`budget`のfragmentとして保守的に表示します。

JSONの`excerpt`には全体`logical_offset`、`byte_length`、復元可能な
`bytes_hex`、表示専用の`text_escaped`があります。UTF-8やCRLFの途中でも
hexから原文byteを復元できます。textはANSI・制御文字・双方向/不可視format文字・
backslash・不正UTF-8を
escapeし、原文の代わりにはなりません。text modeも同じ座標・状態・停止理由を
出します。

| option | 既定値 | コマンド全体の課金対象 |
|---|---:|---|
| `--max-scan-bytes <N>` | 256 KiB | hit周辺の1回のlogical range読取量。 |
| `--max-physical-decoded-bytes <N>` | 16 MiB | 交差する全chunkの展開後size。展開前に判定。 |
| `--max-physical-decoded-chunks <N>` | 64 | 交差chunk数。各chunkを1回だけ展開。 |
| `--max-documents <N>` | 100,000 | Document Index全entry数。交差候補は最大256件。 |
| `--max-excerpt-bytes <N>` | 64 KiB | 返す原文byte数。hit全体が収まる必要あり。 |
| `--max-output-bytes <N>` | 1 MiB | hex・IDを含むstdout全byte数。 |
| `--format text\|json` | text | 出力形式。 |

byte上限はbyte数または`KiB`/`MiB`/`GiB`を指定できます。1つの連続範囲を
読む前に、交差chunkの総展開作業を検査するため、再読による予算回避はありません。
探索枠を初めに前後へ分配するので、片側に余裕があっても他方が短縮され得ます。
hit自体が上限に収まらなければ部分的な成功結果を返しません。

`verification.decoded_chunks_verified=true`は実際に読んだchunkだけのReader検証です。
存在するDocument Index blockはopen時に検証し、記録範囲を文書対応に使います。
文書全体checksum、検索queryやIndex網羅性、外部出典の真正性は検証しません。
token hitの所属文書はquery全体が文書内で成立した証明ではありません。

### `qzt inspect-sidecar <FILE.qzt> --sidecar <FILE.qzi> [--format text|json]`

QZTを`QztFileReader`で開き、全QZI sectionのchecksumとsource bindingを検証してから
metadataを表示します。既定のtext出力とJSON出力は`index_type`、`ngram_n`、
`complete`、`high_df_per_million`、`source_size_bytes`、`index_size_bytes`、
`granule_count`、`term_count`、`postings_size_bytes`を含みます。破損または別QZTに
紐づくsidecarは成功summaryを出さずexit `1`になります。inspectionが行うQZT検証は
quick構造検証までです。Core全体の検証には`qzt verify <FILE.qzt> --deep`を使います。
`complete`はsidecar manifestの宣言値で、検索の網羅性の検証結果ではありません。
inspection成功でも全一致箇所にpostingがあるとは証明できません。

### `qzt sidecar-rebuild <FILE> -o <OUTPUT.qzi> [OPTIONS]`

pre.8以降の開発版で `--block-bytes <N>`（正のバイト数、KiB、MiB、GiB）を指定できます。
例は `qzt sidecar-rebuild evidence.qzt -o evidence.qzi --index ngram --block-bytes 64KiB` です。
指定サイズまで連続する行をまとめて索引に記録します。指定より長い行は単独で記録し、
行サイズ制限も適用します。重複する記録を減らせる一方、照合時の読み取りが増える
場合があります。tokenは引き続き同じ行に全キーが必要です。granule数は行のグループ数、
posting数はキーとグループの組の数で計算します。省略時は従来の1行単位です。
異なるキーの数は減らないため、データによっては引き続き上限に達します。

QZIを作ります。`--index token|ngram`（既定token）、`--ngram <N>`（既定3）、
`--max-line-bytes <N|NKiB|NMiB|NGiB>`（既定16 MiB、LFと直前のCRを含む）、
必須`-o, --output`。行上限超過はkey生成前に拒否します。
pre.7とpre.8では上の5つの`--max-build-*`も同じ既定値で使えます。
不正値は副作用前のexit `2`、構築超過/overflowはexit `1`。
超過時は入力QZTと既存出力QZIを保持し、新規完成QZIを残しません。
予算内なら既存のQZI bytes、source bindingと検索結果契約を維持します。
searchで開く際に対象containerとの対応を検証します。

### `qzt verify <FILE> [--quick|--normal|--deep] [--format text|json]`

既定はnormalです。公開pre.8は最後に指定した検証レベルを使います。
pre.8以降の開発版では、`--deep --quick` のように異なるレベルを併記すると
ファイルを開く前に終了コード `2` で拒否します。同じレベルの重複指定は可能です。
自動化ではレベルを1つ指定し、JSONの `level` も確認してください。

| level | 検証内容 |
|---|---|
| `quick` | 構造block、offset、schema、必須checksum、resource limit。 |
| `normal` | quick＋全圧縮chunk checksumと、存在する場合のcontainer prefix checksum。decoded bytesは0。 |
| `deep` | normal＋復号、原文checksum、UTF-8/newline/index/document整合。 |

成功textは従来の先頭3行を維持し、圧縮checksum照合chunk数、展開chunk数、原文checksum状態、
optionalなprefix checksum／Dense Line Index／Document Indexの状態を追加します。
成功JSONは既存の`ok`, `level`, `checked_chunks`, `decoded_bytes`に加え、
`compressed_checksum_chunks`, `decoded_chunks`, `original_checksum_verified`,
`container_checksum_status`, `dense_line_index_status`, `document_index_status`を返します。
`checked_chunks`は全levelでopen時に構造確認したChunk Table entry数です。payload検証数では
ありません。chunk counterは内部で再hashした回数ではなく、異なるchunkの数です。
同じReaderで以前にDeepを実行していても、今回指定したlevelの結果だけを表します。

prefixの状態は`absent`／`present_unchecked`／`verified`、indexの状態は
`absent`／`stored_block_verified`／`source_checked`です。保存blockの状態はblock checksum、
schema、containerとのbinding、descriptorの物理保存範囲の検証を意味します。
この段階ではDocument Indexの論理範囲やchunk spanは未照合です。
DeepではDLIのoffsetを復号byteと照合します。
Document Indexは文書byteのhash、論理範囲境界、chunk spanを照合しますが、正確な行位置・
行数まで原文と照合したという意味ではありません。未知のoptional blockは対象外です。
prefix checksumの対象はFooter Payload直前までで、全ファイルではありません。

失敗JSONは
`ok:false`, `level`, `error`を持ち、安定性契約どおりstdoutへ出して終了`1`です。

```json
{"ok":true,"level":"deep","checked_chunks":1,"compressed_checksum_chunks":1,"decoded_chunks":1,"decoded_bytes":11,"original_checksum_verified":true,"container_checksum_status":"verified","dense_line_index_status":"absent","document_index_status":"absent"}
```

### `qzt attest [--level quick|normal|deep] <FILE>`

既定deep。optionはfileの前後どちらでも使えます。検証成功まで何も出さず、成功後に
正準JSON 1行だけを書きます。top-levelの`attestation_schema`は
`qzt-attestation-v1`です。`format: "qzt-0.1"`はQZTコンテナ形式を示します。
他のtop-level fieldは`chunk_count`, `container_checksum`,
`container_id`, `final_file_size`, `format`, `line_count`, `original_checksum`,
`original_size`, `verify`で、nested `verify`は`checked_chunks`,
`compressed_checksum_chunks`, `container_checksum_status`, `decoded_bytes`,
`decoded_chunks`, `dense_line_index_status`, `document_index_status`, `level`,
`original_checksum_verified`を
持ちます。[アテステーション正準形](#アテステーション正準形)と
[署名guide](guides/attestation.md)を参照してください。

## プロファイル

| profile | v0.1での実挙動 |
|---|---|
| `minimal` | metadataで用途宣言。CLIは全入力path。optional index既定なし。 |
| `core` | 既定。Dense offの単一入力packはpayloadをstreamします。memoryはchunk bufferと`O(chunk_count)` metadataで、定数memory SLAではありません。 |
| `log` | metadata用途宣言以外は同じoptionのcoreと同じ物理layout。全入力path。 |
| `archive` | metadata用途宣言以外は同じoptionのcoreと同じ物理layout。全入力path。 |
| `memory` | Document Index必須のため`pack-docs`を使う。取得向けchunk既定と2048行以上のDense自動生成。 |

v0.1の`minimal`, `log`, `archive`は別compression algorithmではなく正直な用途宣言です。
主な物理差はprofile名だけでなくchunk設定とoptional indexから生じます。

## JSON例

fixtureの`info` identityです（空白は契約外）。

```json
{"format":"qzt-0.1","container_id":"ea4b7a560231e640c9ab0c838cc22a78","profile":"core","original_size":55,"compressed_size":2536,"original_checksum":{"algorithm":"blake3","value":"ea4b7a560231e640c9ab0c838cc22a7813bbc864d5a9f8a850df7ca5960dff30"},"newline_mode":"lf","chunk_count":1,"line_count":4,"zstd_level":0,"target_chunk_size":4194304,"max_chunk_size":16777216,"dense_line_index":false,"document_index":true,"document_count":2}
```

`docs --format json`はoffset 0/length 28/first line 1の`demo/alpha.txt`と、
offset 28/length 27/first line 3の`demo/beta.txt`を返します。
`search shared --format json`はlogical offset 15と42のverified hitを返しました。
非安定な時間値・浮動小数表記はここでは省略します。

## アテステーション正準形

他のJSONと異なり、attest byte列は署名可能な安定契約です。

- 無意味な空白なしの1 object/1 line。
- top-level/nested keyを辞書順。
- lowercase hex、JSON integer、legacyで`container_checksum`がない場合だけ`null`。
- path/host/clock/locale等の環境依存値なし。
- 末尾LFちょうど1つ。
- fieldは`attestation_schema`, `chunk_count`, `container_checksum`, `container_id`,
  `final_file_size`, `format`, `line_count`, `original_checksum`,
  `original_size`, `verify`（上記の検証範囲field）。

#292より前のschema fieldがない出力はlegacy v0です。保存済みの旧byte列とその署名を
組として維持し、旧出力の再生成には[署名guide](guides/attestation.md)記載の旧CLI commitを
固定します。現CLIのv1出力には新しい署名・timestampが必要です。CLI更新だけによる
attestation byte差を、QZT原文の破損と判断しないでください。

実行済み`tests/vectors/valid_c1.qzt.hex` fixture出力:

```json
{"attestation_schema":"qzt-attestation-v1","chunk_count":1,"container_checksum":{"algorithm":"blake3","value":"d05f9357b3182e0e164b508b6cdfd1a2f421559df6886ee2701b330cd5b3a32d"},"container_id":"9885af894b1ee70d8c2cda08e9c68b81","final_file_size":1854,"format":"qzt-0.1","line_count":2,"original_checksum":{"algorithm":"blake3","value":"9885af894b1ee70d8c2cda08e9c68b813aec801465b87a0c16d355d7413b32b7"},"original_size":11,"verify":{"checked_chunks":1,"compressed_checksum_chunks":1,"container_checksum_status":"verified","decoded_bytes":11,"decoded_chunks":1,"dense_line_index_status":"absent","document_index_status":"absent","level":"deep","original_checksum_verified":true}}
```

## 制限

- CLI dictionary書込は未実装で、`--dict none`だけを受理します。
- normalized Unicode searchはありません。raw tokenはASCII英数字、ngramはraw
  UTF-8/scalarです。
- QZT stdout出力はseekが必要なため未対応です。
- `pack-docs`は非streamingで、basename由来UTF-8 IDは一意である必要があります。
- technical previewです。明示したv0.1契約は安定ですが、未規定の表示・性能詳細は非安定です。

## 例の再現方法

repository rootから実行してください。掲載出力は次のLF入力とrepository binaryで
実行しました。

```sh
set -eu
cargo build --all-features --bin qzt
QZT_BIN="$(pwd)/target/debug/qzt"
QZT_EXAMPLE_DIR="$(mktemp -d)"
trap 'rm -rf -- "$QZT_EXAMPLE_DIR"' EXIT
cd "$QZT_EXAMPLE_DIR"
printf 'alpha evidence\nshared token\n' > alpha.txt
printf 'beta evidence\nshared token\n' > beta.txt
"$QZT_BIN" pack-docs alpha.txt beta.txt --doc-id-prefix demo/ -o evidence.qzt
"$QZT_BIN" info evidence.qzt --format json
"$QZT_BIN" verify evidence.qzt --deep --format json
"$QZT_BIN" range evidence.qzt --bytes 0:15
"$QZT_BIN" range evidence.qzt --lines 2:3
"$QZT_BIN" line evidence.qzt 1
"$QZT_BIN" docs evidence.qzt --format json
"$QZT_BIN" doc evidence.qzt demo/beta.txt
"$QZT_BIN" search evidence.qzt shared --format json
"$QZT_BIN" sidecar-rebuild evidence.qzt --index token -o evidence.qzi
"$QZT_BIN" search evidence.qzt shared --sidecar evidence.qzi --format json
"$QZT_BIN" attest evidence.qzt --level deep
"$QZT_BIN" export evidence.qzt -o exported.txt
```

最後にexport fileと2入力の連結をbyte単位で比較しました。`query_time_ms`は再実行で変化し、
安定性契約どおりです。
