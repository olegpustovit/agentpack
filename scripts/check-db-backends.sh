#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
repo=$(pwd)
if [ -z "${AGENTPACK_LIB_PM:-}" ]; then
    exec "$repo/scripts/run-with-pm.sh" "$repo/scripts/check-db-backends.sh" "$@"
fi
go=${GO:-go}
case $("$go" env GOHOSTOS) in
    linux) library=libap_db.so ;;
    darwin) library=libap_db.dylib ;;
    windows) library=ap_db.dll ;;
    *) echo "Native DB qualification requires Linux, macOS, or Windows" >&2; exit 1 ;;
esac

db_library=${2:-}
if [ -n "$db_library" ]; then
    test -f "$db_library" && test -s "$db_library" || {
        echo "DB qualification requires the supplied release library: $db_library" >&2
        exit 1
    }
else
    (
        cd rustlibs
        toolchain=$(rustup show active-toolchain)
        toolchain=${toolchain%% *}
        rustup run "$toolchain" cargo t -p ap_db
        rustup run "$toolchain" cargo build --locked -p ap_db --target-dir target
    )
    db_library="$repo/rustlibs/target/debug/$library"
fi

reports=${1:-}
test_backend() {
    backend=$1
    shift
    if [ -z "$reports" ]; then
        "$go" test -tags db_qualification -count=1 -timeout 10m "$@"
        return
    fi
    report="$reports/db-$backend.jsonl"
    if ! "$go" test -tags db_qualification -count=1 -timeout 10m -json "$@" > "$report"; then
        tail -n 40 "$report"
        return 1
    fi
    printf 'DB %s test events: %s\n' "$backend" "$report"
}

# The tag includes gateway persistence fixtures that need private entry points.
set -- ./internal/state ./internal/session ./internal/obs ./internal/gateway ./internal/gateway/crew \
    ./internal/gateway/mcp ./internal/gateway/mesh ./internal/network ./internal/registry ./internal/cli
# macOS sh can retain assignments made before a shell function call.
(
    AGENTPACK_REQUIRE_DB_TOMBSTONE_COLLECTION=1 AGENTPACK_REQUIRE_DB_TYPED_ARCHIVE_JOURNAL=1 AGENTPACK_REQUIRE_DB_TYPED_FIELD_WRITE=1 AGENTPACK_REQUIRE_DB_STORED_FIELD_CONFLICT=1 AGENTPACK_REQUIRE_DB_STORED_SESSION_OWNER=1 AGENTPACK_REQUIRE_DB_CREW_THREAD_OWNER=1 AGENTPACK_REQUIRE_DB_LEGACY_INCARNATION=1 AGENTPACK_REQUIRE_DB_ARCHIVE_READS=1 AGENTPACK_REQUIRE_DB_CREW_MEMORY_DECISION=1 AGENTPACK_REQUIRE_DB_BATCH_TX=1 AGENTPACK_REQUIRE_DB_TYPED_APPLY_PATH=1 \
    AGENTPACK_LIB_DB="$db_library" AGENTPACK_IMPL_DB= AGENTPACK_IMPL_DB_APPLY= AGENTPACK_REQUIRE_DB_FIELD_WRITE=1 AGENTPACK_REQUIRE_DB_BOOTSTRAP=1 AGENTPACK_REQUIRE_DB_TYPED_EVENT=1 AGENTPACK_REQUIRE_DB_DEFERRED_REPLAY=1 AGENTPACK_REQUIRE_DB_BATCH_PERSIST=1 AGENTPACK_REQUIRE_DB_PAGE_FINISH=1 AGENTPACK_REQUIRE_DB_PAGE_TX=1 CGO_ENABLED=0 \
        test_backend native "$@"
)
AGENTPACK_LIB_DB= AGENTPACK_IMPL_DB=go AGENTPACK_IMPL_DB_APPLY= CGO_ENABLED=0 \
    test_backend go "$@"

if [ -n "$reports" ]; then
    for test in TestStatePoolsUseSelectedBackend TestStateRollbackReopensNativeDatabase TestNativeReplicationReadsMatchGo TestNativeApplyPersistenceMatchesGo \
        TestNativeBootstrapMatchesGo TestNativeCaptureInstallationMatchesGo TestNativeFieldConflictMatchesGo TestNativeStoredFieldConflictMatchesGo TestNativeSessionOwnerMatchesGo TestNativeStoredSessionOwnerMatchesGo TestNativeCrewThreadOwnerMatchesGo TestNativeLegacyIncarnationMatchesGo TestNativeCrewMemoryDecisionMatchesGo \
        TestNativeTypedEventReplayWireMatchesGo TestConversationEventApplyArbitrationAndRollback TestCompleteReplayVisibilityRollback \
        TestApplyPageRollsBackBeforeCursorAndSignal TestFinishApplyPageCursorModes TestApplyPageTransactionRequiresFinalization TestNativeApplyBatchTransaction TestNativeApplyPathUsesTypedDatabaseOperations TestDefaultNativeAndGoMeshRollbackParity/native-to-go TestDefaultNativeAndGoMeshRollbackParity/go-to-native TestStateCanceledBusyWriterReleasesConnection \
        TestTombstoneCollectionRollsBack TestStandaloneArchivePruneCollectsTombstones \
        TestNativeArchiveReadsAndPruneRollback TestArchiveJournalAcknowledgementAndRollback TestArchiveJournalReplayWireAndRollback TestTypedReplicatedFieldSchema \
        TestDeferredReplayReconciliationRollsBack/native TestDeferredReplayReconciliationRollsBack/go \
        TestReplicatedFieldMutationRollsBack/go-to-native TestReplicatedFieldMutationRollsBack/native-to-go; do
        if ! jq -es --arg name "$test" 'any(.[]; .Test == $name and .Action == "pass")' "$reports/db-native.jsonl" >/dev/null; then
            echo "Required native DB case did not pass: $test" >&2
            exit 1
        fi
    done
    if ! jq -es 'any(.[]; .Test == "TestReplicatedFieldMutationRollsBack/go" and .Action == "pass")' "$reports/db-go.jsonl" >/dev/null; then
        echo "Forced-Go field mutation rollback did not pass" >&2
        exit 1
    fi
fi
