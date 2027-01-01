# Decision records

Most of Meridian was built quickly by parallel pieces of work, and each made
design choices on its own, listed them in a pull request body, and merged. This
directory gathers the ones that change what a user sees, one short record each:
the context, the choice, the alternatives, and whether the owner has accepted
it.

A record's status is **proposed** until the owner accepts it or changes it. A
choice that is changed becomes an issue, and the record is updated to say so
and to point at the issue. An accepted record is a fact the reference pages
can rely on.

The [plans](../plans/README.md) say what was designed; the records say what
was decided while building. Where a plan and a record differ, the record
describes the code.

## Adding a record

A design choice made in a pull request gets a record in the same pull request:
copy the shape of any file here, number it after the last, and link it from the
page it affects. The pull request template asks for it.

The three sections are not a convention:
`crates/meridian-cli/tests/docs_claims.rs` reads this table and fails when a
record it lists carries any `##` section other than **Context**, **The choice**
and **Alternatives**. Anything else it has to say — what is still open, what
the parts are, what it costs — goes under one of the three as a `###`.

## Records

| Record | Area | Status |
|---|---|---|
| [A notify's `on` accepts only `changed`](0001-notify-on-accepts-only-changed.md) | Language | proposed |
| [`metadata.labels` select documents and are not passed to plugins](0002-labels-select-documents-only.md) | Language | proposed |
| [With no data given, editors treat every `when` as true](0003-editors-treat-every-when-as-true.md) | Language | proposed |
| [A value placed by interpolation is always literal text](0004-placed-values-are-literal.md) | Language | proposed |
| [Packer sits under infrastructure as code](0005-packer-is-infrastructure-as-code.md) | Categories | proposed |
| [cloud-init sits under configuration management](0006-cloud-init-is-configuration-management.md) | Categories | proposed |
| [Containerization accepts both document kinds](0007-containerization-accepts-both-kinds.md) | Categories | proposed |
| [`compile`, `plan` and `apply` do not run compile rules](0008-compile-rules-are-a-separate-command.md) | Compile rules | superseded by 0096 |
| [`no-override` allows restating a value and `final` does not](0009-no-override-allows-restating.md) | Compile rules | proposed |
| [Group and layer paths are case-sensitive](0010-group-paths-are-case-sensitive.md) | Compile rules | proposed |
| [There is no central module index](0011-no-central-module-index.md) | Modules | proposed |
| [One version of each module per project](0012-one-version-of-a-module-per-project.md) | Modules | proposed |
| [Registry logins are read only from Docker's `auths`](0013-registry-logins-from-docker-auths-only.md) | Modules | proposed |
| [The lock file does not record who signed a module](0014-lock-file-does-not-record-the-signer.md) | Modules | proposed |
| [Plugin signatures default to `require` in a release and `off` from source](0015-plugin-signatures-require-in-a-release.md) | Releases | proposed |
| [The Windows named pipe can be opened for reading by any local account](0016-windows-pipe-readable-by-local-accounts.md) | Releases | proposed |
| [cloud-init's `apply` does not touch a machine](0017-cloud-init-apply-touches-no-machine.md) | Targets | proposed |
| [Helm's plan does not detect live drift](0018-helm-plan-does-not-detect-live-drift.md) | Targets | proposed |
| [Podman output is Quadlet units only](0019-podman-output-is-quadlet-units-only.md) | Targets | proposed |
| [Terraform import renames colliding names](0020-terraform-import-renames-colliding-names.md) | Targets | proposed |
| [A dispatch of the release workflow at a `v*` tag is a release](0021-a-dispatch-at-a-tag-is-a-release.md) | Releases | proposed |
| [A secret has one place on each containers target](0022-a-secret-has-one-place-on-each-containers-target.md) | Targets | proposed |
| [Project settings are keyed by the plugin's short names, and the environment wins](0023-project-settings-named-by-the-plugin-and-the-environment-wins.md) | Plugins | proposed |
| [Shared param kinds are checked once, strictly, for all six configuration management targets](0024-shared-param-kinds-are-checked-once-strictly.md) | Targets | proposed |
| [A stop is asked of the plugin, and an interrupted run is not rolled back](0025-a-stop-is-asked-of-the-plugin-and-an-interrupted-run-is-not-rolled-back.md) | Runs | proposed |
| [An error's kind is a fixed code that is never reused](0026-error-codes-are-fixed-words-and-never-reused.md) | Core | proposed |
| [YAML tags other than `!!str` are refused, and `08` is text](0027-yaml-tags-are-refused-and-08-is-text.md) | Language | proposed |
| [A key reaches a host through an agent Meridian starts](0028-a-key-reaches-a-host-through-an-agent-meridian-starts.md) | Targets | proposed |
| [A cloud credential reaches a tool in its environment](0029-a-cloud-credential-reaches-a-tool-in-its-environment.md) | Targets | proposed |
| [A command's JSON result is one object, and a plan with changes exits 2 only when asked](0030-json-output-is-one-object-and-plan-exits-2-only-when-asked.md) | Core | proposed |
| [Tool-wide settings live under `spec.settings`, not in a resource](0031-tool-wide-settings-live-under-spec-settings.md) | Language | proposed |
| [A configuration management target takes its tool's own types beside the shared types, and a colliding name is written `native/<name>`](0032-native-types-beside-the-six-and-a-prefix-for-colliding-names.md) | Targets | proposed |
| [A pipeline engine is shown the events and the report, and nothing formatted a second time](0033-annotations-come-from-events-and-the-report-only.md) | Reporting | proposed |
| [A refusal's rule is one of a registry, and the same mistake has the same name on every target](0034-a-refusal-rule-is-one-of-a-registry.md) | Core | proposed |
| [The MCP server is a subcommand of `meridian`, read-only, speaking the protocol itself](0035-the-mcp-server-is-a-read-only-subcommand.md) | Tooling | proposed |
| [A tool's published schema file is fetched over HTTPS, pinned by its hash, and the last copy stands in offline](0036-a-published-schema-file-is-fetched-over-https-pinned-by-hash-and-reused-offline.md) | Tooling | proposed |
| [A test is a document of cases over compile and plan, and never a script](0037-a-test-is-a-document-of-cases-over-compile-and-plan.md) | Testing | proposed |
| [An apply from a saved plan applies that plan or nothing, and the file never holds a value](0038-an-apply-from-a-saved-plan-applies-that-or-nothing.md) | Orchestrator | proposed |
| [An analyzer reads the compiled files on disk, and every finding points at the document](0039-an-analyzer-reads-the-compiled-files-and-a-finding-points-at-the-document.md) | Runs | proposed |
| [The common infrastructure types are a small core, checked once and mapped by each target per cloud](0040-common-infrastructure-types-are-a-small-core-mapped-per-cloud.md) | Targets | proposed |
| [Tool schemas travel as signed OCI bundles, chosen by the types the documents use and pinned by digest](0041-tool-schemas-travel-as-signed-oci-bundles-chosen-by-the-types-the-documents-use.md) | Tooling | proposed |
| [`adopt` is a field of the resource, and each target says how it adopts](0042-adopt-is-a-resource-field-and-a-target-says-how-it-adopts.md) | Language | proposed |
| [`meridian retarget` writes a new file from what the old tool reports](0043-retarget-writes-a-new-file-from-what-the-old-tool-reports.md) | Core | proposed |
| [Tool output is kept, masked, on the machine that ran it, and never in the record](0044-tool-output-is-kept-masked-on-the-machine-that-ran.md) | Runs | proposed |
| [Package-manager listings are sent by a workflow and start private](0045-package-manager-listings-start-private.md) | Releases | proposed |
| [A `--tool-debug` level is mapped by each target to its tool's own switch](0046-a-tool-debug-level-is-mapped-by-each-target-to-its-own-switch.md) | Runs | proposed |
| [Credentials come from providers, and passwords only on request](0047-credentials-come-from-providers-and-passwords-only-on-request.md) | Secrets | accepted |
| [`destroy` is an optional plugin operation, run last stage first](0048-destroy-is-an-optional-plugin-operation-run-last-stage-first.md) | Orchestrator | proposed |
| [A failed resource is named with a fixed cause word, and the tool's words stay on the machine that ran](0049-a-failed-resource-is-named-with-a-fixed-cause-and-its-words-stay-local.md) | Runs | proposed |
| [A lifecycle case provisions, verifies and always destroys](0050-a-lifecycle-case-provisions-verifies-and-always-destroys.md) | Testing | proposed |
| [`meridian diagnose` reads the record and runs nothing](0051-diagnose-reads-the-record-and-runs-nothing.md) | Runs | proposed |
| [`meridian inspect` reads one resource through an optional plugin call](0052-inspect-reads-one-resource-through-an-optional-plugin-call.md) | Runs | proposed |
| [The run id is carried in the data and read as `meridian.run.id`](0053-the-run-id-is-carried-in-the-data-and-read-as-meridian-run-id.md) | Language | proposed |
| [A lab is a matrix over lifecycle cases, and sweep reads the state](0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md) | Testing | proposed |
| [A nightly is a rolling pre-release of `main`](0055-a-nightly-is-a-rolling-pre-release-of-main.md) | Releases | proposed |
| [Meridian runs a notify the tool cannot, after the stage applies](0056-meridian-runs-a-notify-the-tool-cannot-after-the-stage-applies.md) | Runs | proposed |
| [Kubernetes applies `dependsOn` in waves and waits between them](0057-kubernetes-applies-depends-on-in-waves-and-waits-between.md) | Runs | proposed |
| [A run appends its events, and is held to scale budgets](0058-a-run-appends-its-events-and-is-held-to-scale-budgets.md) | Runs | proposed |
| [A tool that saves no plan is planned again and must match](0059-a-tool-that-saves-no-plan-is-planned-again-and-must-match.md) | Runs | accepted |
| [An `adopt: replace` removes what exists and makes it again from the document](0060-an-adopt-replace-removes-what-exists-and-makes-it-again.md) | Targets | proposed |
| [A configuration management target destroys by applying the document's inverse](0061-a-configuration-management-target-destroys-by-applying-the-inverse.md) | Targets | proposed |
| [A configuration management document stores its teardown beside it, and `destroy` runs it](0062-a-configuration-management-document-stores-its-teardown-beside-it-and-destroy-runs-it.md) | Targets | proposed |
| [A fault is a document the lab proves per environment](0063-a-fault-is-a-document-the-lab-proves.md) | Testing | accepted |
| [A step's tool, endpoint and credential are checked through an optional plugin call](0064-a-step-is-checked-through-an-optional-plugin-call.md) | Runs | proposed |
| [cloud-init delivers a secret file over SSH and the user-data waits for it](0065-cloud-init-delivers-a-secret-file-over-ssh-and-the-user-data-waits.md) | Targets | proposed |
| [A plan or an apply can be narrowed to named endpoints and resources](0066-a-plan-or-an-apply-can-be-narrowed-to-endpoints-and-resources.md) | Runs | proposed |
| [A destroy removes an adopted resource like one Meridian made](0067-a-destroy-removes-an-adopted-resource-like-one-meridian-made.md) | Targets | proposed |
| [A dependency or a notify can name another document](0068-a-dependency-or-notify-can-name-another-document.md) | Language | proposed |
| [A document that must compile for every target is refused by `validate --portable`](0069-a-document-that-must-compile-for-every-target-is-refused.md) | Language | proposed |
| [`diagnose --against` compares a failed run with the last good one](0070-diagnose-against-compares-with-the-last-good-run.md) | Runs | proposed |
| [A probe is its own call, and it shares `Check`'s result](0071-a-probe-is-its-own-call-and-shares-checks-result.md) | Plugins | proposed |
| [A sweep by tag deletes by cloud id, and never runs a plugin](0072-a-sweep-by-tag-deletes-by-cloud-id-and-never-runs-a-plugin.md) | Testing | proposed |
| [A stored teardown is the inverse of what the apply compiled](0074-a-stored-teardown-is-the-inverse-of-what-the-apply-compiled.md) | Targets | accepted |
| [A plugin writes an imported name as its own tool's reference](0075-a-plugin-writes-an-import-name-as-its-own-tools-reference.md) | Language | proposed |
| [A lifecycle case reads each case a deployed service reports](0076-a-lifecycle-case-reads-each-case-a-deployed-service-reports.md) | Testing | proposed |
| [Hyper-V is planned by Meridian from its own cmdlets](0077-hyper-v-is-planned-by-meridian-from-its-own-cmdlets.md) | Targets | proposed |
| [An on-premises endpoint is a kind per vendor, with a server](0078-an-on-premises-endpoint-is-a-kind-per-vendor-with-a-server.md) | Language | proposed |
| [Every unary plugin call has a deadline, and a tool-running call is given longer](0082-every-unary-plugin-call-has-a-deadline.md) | Plugins | proposed |
| [Nomad registers jobs in order and Meridian restarts them](0083-nomad-registers-jobs-in-order-and-meridian-restarts-them.md) | Targets | accepted |
| [The quick start uses the sign-in the shell already has](0084-the-quick-start-uses-the-sign-in-the-shell-already-has.md) | Operations | proposed |
| [A directory given to a command is the workflow its documents make](0085-a-directory-given-to-a-command-is-the-workflow-its-documents-make.md) | Language | proposed |
| [A cluster from infrastructure is reached as a cloud identity](0091-a-cluster-from-infrastructure-is-reached-as-a-cloud-identity.md) | Language | proposed |
| [A Data document lays out the layers and how each key merges](0096-a-data-document-lays-out-the-layers-and-how-each-key-merges.md) | Language | proposed |
| [Merge rules reach any path](0097-merge-rules-reach-any-path.md) | Language | proposed |
| [forEach and file templates](0098-foreach-and-file-templates.md) | Language | proposed |
| [Parameters and functions](0099-parameters-and-functions.md) | Language | proposed |
| [Definitions, `final` and requirements](0100-definitions-and-final.md) | Language | proposed |
| [Composites](0101-composites.md) | Language | proposed |
| [A project chooses what runs only when trusted](0102-a-project-chooses-what-runs-only-when-trusted.md) | Plugins | proposed |
| [Composites and functions a module ships](0103-module-composites-and-functions.md) | Language, modules | proposed |
| [`include`](0104-include.md) | Language | proposed |
| [Data layers: several files, globs and `when`](0105-layer-paths-globs-and-when.md) | Data | proposed |
| [`extends`: one document as an overlay on another](0106-extends.md) | Language | proposed |
| [Parameters looked up in the data](0107-parameters-looked-up-in-data.md) | Language, data | proposed |
| [Inventory and endpoints](0108-inventory-and-endpoints.md) | Language | proposed |
| [Data per endpoint](0109-data-per-endpoint.md) | Language | proposed |
| [Configurations assigned from data](0110-configurations-assigned-from-data.md) | Language | proposed |
| [A `force` lets an absent mount remove its point, when it is empty](0111-a-force-lets-an-absent-mount-remove-its-point-when-it-is-empty.md) | Language | proposed |
| [Data sources](0114-data-sources.md) | Language | proposed |
| [Teardown of instances the data no longer assigns](0115-teardown-of-unassigned-instances.md) | Language | proposed |
| [Default tags](0116-default-tags.md) | Language, infrastructure | proposed |
| [Import from a live cloud reads the cloud's APIs](0117-import-from-a-live-cloud-reads-the-clouds-apis.md) | Core | proposed |
