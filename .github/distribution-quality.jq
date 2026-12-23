[.[].check_runs[]
 | select(.head_sha == $sha and .app.id == 6070083 and .name == "Treewitness")]
| max_by(.id)
| .status == "completed" and .conclusion == "success"
