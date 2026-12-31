# Examine a packaged review

On the dispatch host, run `critx-workflow decide WORK > host.decide.json`. Transfer that result separately from the snapshot. Place the inventory named by `result.snapshot.key` at the package root under its original filename, with its bodies at their bound keys relative to it. From that directory, use Bash, `jq` and a CERT CLI that accepts `--examined-review`, `--requirements-binding`, `--snapshot-binding` and repeated `--route-admission` and `--route-receipt` options. Check `review_selection` in `critx-cert capabilities`.

Workflow and CERT read reviews through Foundation’s `critx-protocol` library. You can examine the package without installing Workflow on the examination host. Supply the review, requirements, snapshot and dispatch bindings from the host decision: the examiner takes none of those selections from the package it checks.

```bash
examine() {
  local host=$1 review snapshot requirements route
  local -a pins=(--examined-review "$(jq -ce .result.examined_review "$host")"
                 --requirements-binding "$(jq -ce .result.requirements "$host")"
                 --snapshot-binding "$(jq -ce .result.snapshot "$host")")
  review=${2:-$(jq -er .result.examined_review.key "$host")}
  snapshot=${3:-$(jq -er '.result.snapshot.key | split("/") | last' "$host")}
  requirements=$(jq -er .result.requirements.key "$host")
  while IFS= read -r route; do
    pins+=(--route-admission "$(jq -c .admission <<<"$route")"
           --route-receipt "$(jq -c .receipt <<<"$route")")
  done < <(jq -c '.result.selected_routes[]? | select(.witnessed | length > 0)' "$host")
  critx-cert analyze "$review" --input "$snapshot" --requirements "$requirements" --independent "${pins[@]}"
}
examine /path/to/host.decide.json
```

Pass every listed route with witnessed units to one examination. Each admission is paired by position with the receipt from the same host row. A route without witnessed units earned no credit. The examiner does not authenticate the actor.

## Try both publication orders and recovery

This Unix fixture dispatches a local executable instead of a model. From a Workflow checkout with the locked dependencies cached, generate the packages and use the Bash function above. The host results and examiner records stay outside the packages.

```bash
export WORKFLOW_REVIEW_FIXTURES="$(mktemp -d)"
cargo test --locked --offline -p critx-workflow --no-default-features --test agents route_package_
cargo test --locked --offline -p critx-workflow --no-default-features --test agents ac_01_3_admitted_fixture_launcher_binds_critic_approval_and_delivery_judgement
cargo test --locked --offline -p critx-workflow --no-default-features --test agents decide_dispatch_controls
cargo test --locked --offline -p critx-workflow --no-default-features --test agents admitted_delivery_preserves_published_remarks_and_ignores_claimed_closures
cargo test --locked --offline -p critx-workflow --no-default-features --features review --test agents earlier_delivery_keeps_stated_person_judgement
cargo test --locked --offline -p critx-workflow --no-default-features --features review --test agents studio_judgement_counts_in_either_waiver_order
cargo test --locked --offline -p critx-workflow --no-default-features --lib ac_01_4_fixed_input_supersedes_but_retains_divergent_attempts
cd "$WORKFLOW_REVIEW_FIXTURES"
for order in clean-first finding-first recovery; do (
  cd "$order" || exit
  examine "../$order.decide.json" > "../$order-positive.json"
  if [[ $order != recovery ]]; then
    examine "../$order.decide.json" separate.json separate-inventory.json > "../$order-separate.json"
  fi
); done
(cd historical && examine ../historical.decide.json > ../historical-positive.json)
(cd earlier-delivery && examine ../earlier-delivery.decide.json > ../earlier-delivery-positive.json)
(cd claimed-closure && examine ../claimed-closure.decide.json > ../claimed-closure-positive.json)
for order in judgement-only waiver-first judgement-first stated-waiver; do (
  cd "$order" && examine "../$order.decide.json" > "../$order-positive.json"
); done
```

In both orders, the host-selected credit input gives six `independent-review` passes. Each pass names the origin and the provider/model observed by its dispatch. The other origin’s unsupported judgement remains in the full review; its blocking finding `blocker` and the `deferred` finding it cites stay open. These examinations are incomplete (exit 1). The separate-turn control substitutes a different review and inventory while keeping the host decision fixed. The examiner refuses the binding mismatch (exit 2) before scoring any units.

In recovery, two dispatches cover all six units. A person’s clean judgement and waiver remain in the publication as claims. Neither cancels that coverage. In `claimed-closure`, the unstated rejection and resolution close neither finding.

In the historical package, the cited bytes are under `review-context/<path digest>/<byte digest>`; binding the citations changes only review keys. The host selects stated acts separately and retains the source key pinned by each witnessed dispatch.

In `earlier-delivery`, the examined input retains a stated studio judgement at its earlier revision under `review-context/`. Its source inventory still identifies the original bytes; it does not judge the changed passage.

Compare the `judgement` rows in `judgement-only`, `waiver-first` and `judgement-first`: the configured fixture reviewer’s studio judgement counts whether the claimed waiver is absent, imported first or imported last. In `stated-waiver`, the host attests the waiver before the judgements; the current judgements count. These are attribution rows. A person’s local session or attestation is not an independent model dispatch.
