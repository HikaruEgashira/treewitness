# Repository instructions

## Quality record

The required `Treewitness` check compares `.github/local-runs/quality` with the committed tree. Any change to another file makes the record stale, and the check then fails.

1. Run `cargo test --workspace --locked`. Continue only if every test passes. The record states that this tree was tested.
2. Stage every change.
3. Write the record as the last step, then stage it:

   ```sh
   printf 'quality-v1 %s\n' "$(git ls-tree -rz --full-tree "$(git write-tree)" |
     perl -0ne 'print unless /\t\.github\/local-runs\/quality\0$/' |
     git hash-object --stdin)" > .github/local-runs/quality
   git add .github/local-runs/quality
   ```

The command needs only Git and Perl, and it reads the index, so no commit is required. Repeat all steps after any later edit or rebase.
