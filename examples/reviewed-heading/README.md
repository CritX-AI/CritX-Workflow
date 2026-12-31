# Review a changed JSON heading

This self-contained example prepares a disposable Git project with one JSON file (`subject.json`) under the `reviewed` profile (planned routine work requiring no critic), freezes the plan against the baseline, edits the heading, runs the installed `json-syntax` check, and evaluates the delivery decision.

## Prepare, run, and derive review units

From the Workflow checkout with `critx-workflow` and `critx-runners` on `PATH`, create a temporary directory (`trial=$(mktemp -d)` in POSIX `sh`, or `$trial = New-Item -ItemType Directory (Join-Path $env:TEMP ([guid]::NewGuid()))` in PowerShell); `prepare.py` selects the compiled catalog cell for `x86_64` Linux (`x86_64-unknown-linux-gnu`), `x86_64` Windows (`x86_64-pc-windows-msvc`), or `aarch64` (ARM64) macOS (`aarch64-apple-darwin`).

POSIX shell:

```sh
python3 examples/reviewed-heading/prepare.py "$trial/heading"
cd "$trial/heading"
critx-workflow work reviewed plan.json --base HEAD > "$trial/plan.json"
printf '%s\n' '{"heading":"Record handling"}' > subject.json
critx-workflow run heading > "$trial/run.json"
python3 -c 'import sys,json; a=json.load(open(sys.argv[1]))["result"]["detail"]["cells"][0]["report"]["detail"]["attempted_stages"][0]; print(a["stage"], a["outcome"])' "$trial/run.json"
critx-workflow review heading > "$trial/review.json"
```

```text
json-syntax completed
```

Windows PowerShell or PowerShell 7:

```powershell
py -3 examples/reviewed-heading/prepare.py "$trial/heading"; if ($LASTEXITCODE -ne 0) { throw 'Could not prepare the example' }
Set-Location "$trial/heading"
$planned = critx-workflow work reviewed plan.json --base HEAD; if ($LASTEXITCODE -ne 0) { throw ($planned -join "`n") }
[IO.File]::WriteAllText((Join-Path $PWD 'subject.json'), '{"heading":"Record handling"}' + "`n")
$run = critx-workflow run heading; if ($LASTEXITCODE -ne 0) { throw ($run -join "`n") }
$run | py -3 -c "import json,sys; a=json.load(sys.stdin.buffer)['result']['detail']['cells'][0]['report']['detail']['attempted_stages'][0]; print(a['stage'], a['outcome'])"
$review = critx-workflow review heading; if ($LASTEXITCODE -ne 0) { throw ($review -join "`n") }
```

```text
json-syntax completed
```

## Judge the heading in the studio

Run `critx-workflow review heading --inspect` inside the heading project to compare original and edited passages against the latest saved review without altering revisions or judgments.

Run `critx-workflow review heading --studio` in either shell to [judge the wording interactively](../../README.md#judge-the-heading-in-the-studio). Open the printed loopback URL, select the changed heading, record a verdict, and click **Save**; wait for `Saved revision N: PATH` before stopping the studio with Ctrl+C (`subject.json` stays untouched).

## Read the decision

Criterion `AC-1` requires the edited file to parse as JSON. Record the decision and inspect both `AC-1` and overall delivery state:

POSIX shell:

```sh
critx-workflow decide heading > "$trial/decision.json"
python3 -c 'import sys,json; r=json.load(open(sys.argv[1]))["result"]; print("AC-1", r["results"]["AC-1"]["status"]); print("state", r["state"])' "$trial/decision.json"
```

```text
AC-1 accepted_on_evidence
state unfulfilled
```

Windows PowerShell or PowerShell 7 (use `py -3` because Windows PowerShell's `ConvertFrom-Json` rejects objects with an empty JSON key):

```powershell
$decision = critx-workflow decide heading; if ($LASTEXITCODE -ne 0) { throw ($decision -join "`n") }
$decision | py -3 -c "import json,sys; r=json.load(sys.stdin.buffer)['result']; print('AC-1', r['results']['AC-1']['status']); print('state', r['state'])"
```

```text
AC-1 accepted_on_evidence
state unfulfilled
```

`AC-1` passes on syntax evidence while overall delivery remains `unfulfilled`: the syntax run does not establish full member test coverage, and a local studio judgment does not establish independent delivery review.
