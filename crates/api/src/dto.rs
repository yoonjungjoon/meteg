//! API v1 DTOs. Keep required nullable properties distinct from optional keys.
//! Update with the OpenAPI appendix and regenerate bindings using the bindings example.
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct Id(pub String);

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct U63(pub String);

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct Cursor(pub String);

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct GitSha(pub String);

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct Digest(pub String);

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Planning,
    Running,
    Integrating,
    Verifying,
    Blocked,
    Cancelling,
    Cancelled,
    Failed,
    Accepted,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Waiting,
    Ready,
    Running,
    Submitted,
    Blocked,
    Cancelled,
    Failed,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    Leased,
    Executing,
    Submitted,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CallState {
    Queued,
    Reserved,
    InFlight,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CandidateState {
    Built,
    Checking,
    Accepted,
    Rejected,
    Superseded,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum IssuerKind {
    Runner,
    Reviewer,
    Human,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pending,
    Pass,
    Fail,
    RequestChanges,
    Inconclusive,
    Error,
    Skipped,
    Cancelled,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ReservationState {
    Held,
    Uncertain,
    Settled,
    Released,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub code: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ClientSessionPermissions {
    Read,
    Run,
    Review,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ClientSession {
    pub session_token: String,
    pub csrf_token: String,
    pub expires_ms: U63,
    pub permissions: Vec<ClientSessionPermissions>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub project_id: Id,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProjectPage {
    pub items: Vec<Project>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PolicyRequiredChecks {
    pub check_id: Id,
    pub issuer_kind: IssuerKind,
    pub description: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub policy_id: Id,
    pub version: U63,
    pub required_checks: Vec<PolicyRequiredChecks>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProjectDetail {
    pub project: Project,
    pub base_ref: String,
    pub base_sha: GitSha,
    pub policies: Vec<Policy>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CreateRun {
    pub command_id: Id,
    pub project_id: Id,
    pub goal: String,
    pub base_ref: String,
    pub base_sha: GitSha,
    pub policy_id: Id,
    pub budget_micro_usd: U63,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deadline_ms: Option<U63>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Costs {
    pub budget_micro_usd: U63,
    pub held_micro_usd: U63,
    pub uncertain_micro_usd: U63,
    pub spent_micro_usd: U63,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RunSummary {
    pub run_id: Id,
    pub project_id: Id,
    pub goal: String,
    pub base_ref: String,
    pub base_sha: GitSha,
    pub policy_id: Id,
    pub state: RunState,
    pub revision: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub current_candidate_id: Option<Id>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub blocked_reason: Option<String>,
    pub costs: Costs,
    pub created_ms: U63,
    pub updated_ms: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub deadline_ms: Option<U63>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RunPage {
    pub items: Vec<RunSummary>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub epoch_id: Id,
    pub observed_ms: U63,
    #[ts(type = "16")]
    pub hard_limit: i32,
    pub target: i32,
    pub occupied: i32,
    pub sending: i32,
    pub streaming: i32,
    pub queued: U63,
    pub writers: U63,
    pub checks_running: U63,
    pub recovering: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PendingReview {
    pub run_id: Id,
    pub candidate_id: Id,
    pub check_id: Id,
    pub generation: U63,
    pub approval_round: U63,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub cursor: U63,
    pub runs: Vec<RunSummary>,
    pub pending_reviews: Vec<PendingReview>,
    pub occupied_at_cursor: i32,
    pub capacity: Capacity,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct InputRequest {
    pub input_id: Id,
    pub task_id: Id,
    pub prompt: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TaskAllowedActions {
    Cancel,
    RetryTask,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub task_id: Id,
    pub role: String,
    pub goal: String,
    pub state: TaskState,
    pub parent_ids: Vec<Id>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub current_attempt_id: Option<Id>,
    pub generation: U63,
    pub allowed_actions: Vec<TaskAllowedActions>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RunDetailAllowedActions {
    Cancel,
    RetryTask,
    ProvideInput,
    Approve,
    Reject,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RunDetail {
    pub run: RunSummary,
    pub tasks: Vec<Task>,
    pub pending_inputs: Vec<InputRequest>,
    pub allowed_actions: Vec<RunDetailAllowedActions>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub attempt_id: Id,
    pub run_id: Id,
    pub task_id: Id,
    pub generation: U63,
    pub state: AttemptState,
    pub started_ms: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_ms: Option<U63>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AttemptPage {
    pub items: Vec<Attempt>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AttemptDetailWorkspacesMode {
    Read,
    Write,
    Integrate,
    Check,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AttemptDetailWorkspacesState {
    Preparing,
    Active,
    Quarantined,
    Released,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AttemptDetailWorkspaces {
    pub workspace_id: Id,
    pub mode: AttemptDetailWorkspacesMode,
    pub state: AttemptDetailWorkspacesState,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AttemptDetailToolsState {
    Prepared,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AttemptDetailTools {
    pub tool_execution_id: Id,
    pub tool_name: String,
    pub state: AttemptDetailToolsState,
    #[serde(deserialize_with = "Option::deserialize")]
    pub exit_code: Option<i32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub result_id: Option<Id>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AttemptDetail {
    pub attempt: Attempt,
    pub session_ids: Vec<Id>,
    pub workspaces: Vec<AttemptDetailWorkspaces>,
    pub tools: Vec<AttemptDetailTools>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub submission_artifact_id: Option<Id>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct LogPageItems {
    pub attempt_seq: U63,
    pub created_ms: U63,
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct LogPage {
    pub attempt_id: Id,
    pub items: Vec<LogPageItems>,
    pub next_after: U63,
    pub has_more: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    pub state: ReservationState,
    pub reserved_micro_usd: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub actual_micro_usd: Option<U63>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub call_id: Id,
    pub turn_id: Id,
    pub try_no: U63,
    pub session_id: Id,
    pub attempt_id: Id,
    pub task_id: Id,
    pub run_id: Id,
    pub provider: String,
    pub model: String,
    pub state: CallState,
    #[serde(deserialize_with = "Option::deserialize")]
    pub slot: Option<i32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub epoch_id: Option<Id>,
    pub queued_ms: U63,
    pub not_before_ms: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub intent_ms: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub sent_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub headers_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub first_token_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_ms: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub http_status: Option<i32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub reservation: Option<Reservation>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CallPage {
    pub items: Vec<Call>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub next_cursor: Option<Cursor>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub check_id: Id,
    pub generation: U63,
    pub approval_round: U63,
    pub issuer_kind: IssuerKind,
    pub verdict: Verdict,
    #[serde(deserialize_with = "Option::deserialize")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub evidence_id: Option<Id>,
    pub can_review: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CandidateInput {
    pub task_id: Id,
    pub attempt_id: Id,
    pub artifact_id: Id,
    pub position: U63,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ResultCode {
    pub head_sha: GitSha,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ResultReport {
    pub report_id: Id,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum Result {
    ResultCode(ResultCode),
    ResultReport(ResultReport),
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub candidate_id: Id,
    pub run_id: Id,
    pub revision: U63,
    pub state: CandidateState,
    pub base_sha: GitSha,
    pub policy_id: Id,
    pub manifest_digest: Digest,
    pub environment_digest: Digest,
    pub approval_round: U63,
    pub result: Result,
    pub inputs: Vec<CandidateInput>,
    pub checks: Vec<Check>,
    pub blockers: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Diff {
    pub candidate_id: Id,
    pub manifest_digest: Digest,
    pub patch: String,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub artifact_id: Id,
    pub run_id: Id,
    pub kind: String,
    pub digest: Digest,
    pub bytes: U63,
    pub preview: String,
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CancelRunType {
    Cancel,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CancelRunScope {
    Run,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CancelRun {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: CancelRunType,
    pub scope: CancelRunScope,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CancelTaskType {
    Cancel,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CancelTaskScope {
    Task,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CancelTask {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: CancelTaskType,
    pub scope: CancelTaskScope,
    pub task_id: Id,
    #[serde(deserialize_with = "Option::deserialize")]
    pub expected_attempt_id: Option<Id>,
    pub expected_generation: U63,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RetryTaskType {
    RetryTask,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RetryTask {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: RetryTaskType,
    pub task_id: Id,
    #[serde(deserialize_with = "Option::deserialize")]
    pub expected_attempt_id: Option<Id>,
    pub expected_generation: U63,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProvideInputType {
    ProvideInput,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProvideInput {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: ProvideInputType,
    pub input_id: Id,
    pub task_id: Id,
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ApproveCodeType {
    Approve,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ApproveCode {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: ApproveCodeType,
    pub candidate_id: Id,
    pub policy_id: Id,
    pub manifest_digest: Digest,
    pub approval_round: U63,
    pub check_id: Id,
    pub generation: U63,
    pub head_sha: GitSha,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ApproveReportType {
    Approve,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ApproveReport {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: ApproveReportType,
    pub candidate_id: Id,
    pub policy_id: Id,
    pub manifest_digest: Digest,
    pub approval_round: U63,
    pub check_id: Id,
    pub generation: U63,
    pub report_id: Id,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RejectCodeType {
    Reject,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RejectCode {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: RejectCodeType,
    pub candidate_id: Id,
    pub policy_id: Id,
    pub manifest_digest: Digest,
    pub approval_round: U63,
    pub check_id: Id,
    pub generation: U63,
    pub head_sha: GitSha,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RejectReportType {
    Reject,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RejectReport {
    pub command_id: Id,
    pub expected_revision: U63,
    pub r#type: RejectReportType,
    pub candidate_id: Id,
    pub policy_id: Id,
    pub manifest_digest: Digest,
    pub approval_round: U63,
    pub check_id: Id,
    pub generation: U63,
    pub report_id: Id,
    pub reason: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum Command {
    CancelRun(CancelRun),
    CancelTask(CancelTask),
    RetryTask(RetryTask),
    ProvideInput(ProvideInput),
    ApproveCode(ApproveCode),
    ApproveReport(ApproveReport),
    RejectCode(RejectCode),
    RejectReport(RejectReport),
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptEffect {
    Created,
    CancellationRequested,
    RetryQueued,
    InputRecorded,
    ApprovalRecorded,
    Accepted,
    Rejected,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub command_id: Id,
    pub run_id: Id,
    pub revision: U63,
    pub state: RunState,
    pub effect: ReceiptEffect,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub r#type: String,
    pub title: String,
    pub status: i32,
    pub detail: String,
    pub code: String,
    pub request_id: Id,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_revision: Option<U63>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub current_candidate_id: Option<Option<Id>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fields: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ChangeRefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub candidate_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub call_id: Option<Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub through_seq: Option<U63>,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub event_id: U63,
    pub run_id: Id,
    pub revision: U63,
    pub kind: String,
    pub refs: ChangeRefs,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ResetReason {
    CursorExpired,
    CursorAhead,
    SlowConsumer,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Reset {
    pub reason: ResetReason,
}

pub fn typescript() -> String {
    let cfg = ts_rs::Config::default();
    let mut output = String::from("// Generated from meteg-api DTOs. Do not edit.\n");
    for declaration in [
        Id::decl(&cfg),
        U63::decl(&cfg),
        Cursor::decl(&cfg),
        GitSha::decl(&cfg),
        Digest::decl(&cfg),
        RunState::decl(&cfg),
        TaskState::decl(&cfg),
        AttemptState::decl(&cfg),
        CallState::decl(&cfg),
        CandidateState::decl(&cfg),
        IssuerKind::decl(&cfg),
        Verdict::decl(&cfg),
        ReservationState::decl(&cfg),
        Exchange::decl(&cfg),
        ClientSessionPermissions::decl(&cfg),
        ClientSession::decl(&cfg),
        Project::decl(&cfg),
        ProjectPage::decl(&cfg),
        PolicyRequiredChecks::decl(&cfg),
        Policy::decl(&cfg),
        ProjectDetail::decl(&cfg),
        CreateRun::decl(&cfg),
        Costs::decl(&cfg),
        RunSummary::decl(&cfg),
        RunPage::decl(&cfg),
        Capacity::decl(&cfg),
        PendingReview::decl(&cfg),
        Snapshot::decl(&cfg),
        InputRequest::decl(&cfg),
        TaskAllowedActions::decl(&cfg),
        Task::decl(&cfg),
        RunDetailAllowedActions::decl(&cfg),
        RunDetail::decl(&cfg),
        Attempt::decl(&cfg),
        AttemptPage::decl(&cfg),
        AttemptDetailWorkspacesMode::decl(&cfg),
        AttemptDetailWorkspacesState::decl(&cfg),
        AttemptDetailWorkspaces::decl(&cfg),
        AttemptDetailToolsState::decl(&cfg),
        AttemptDetailTools::decl(&cfg),
        AttemptDetail::decl(&cfg),
        LogPageItems::decl(&cfg),
        LogPage::decl(&cfg),
        Reservation::decl(&cfg),
        Call::decl(&cfg),
        CallPage::decl(&cfg),
        Check::decl(&cfg),
        CandidateInput::decl(&cfg),
        ResultCode::decl(&cfg),
        ResultReport::decl(&cfg),
        Result::decl(&cfg),
        Candidate::decl(&cfg),
        Diff::decl(&cfg),
        Artifact::decl(&cfg),
        CancelRunType::decl(&cfg),
        CancelRunScope::decl(&cfg),
        CancelRun::decl(&cfg),
        CancelTaskType::decl(&cfg),
        CancelTaskScope::decl(&cfg),
        CancelTask::decl(&cfg),
        RetryTaskType::decl(&cfg),
        RetryTask::decl(&cfg),
        ProvideInputType::decl(&cfg),
        ProvideInput::decl(&cfg),
        ApproveCodeType::decl(&cfg),
        ApproveCode::decl(&cfg),
        ApproveReportType::decl(&cfg),
        ApproveReport::decl(&cfg),
        RejectCodeType::decl(&cfg),
        RejectCode::decl(&cfg),
        RejectReportType::decl(&cfg),
        RejectReport::decl(&cfg),
        Command::decl(&cfg),
        ReceiptEffect::decl(&cfg),
        Receipt::decl(&cfg),
        Problem::decl(&cfg),
        ChangeRefs::decl(&cfg),
        Change::decl(&cfg),
        ResetReason::decl(&cfg),
        Reset::decl(&cfg),
    ] {
        output.push_str("export ");
        output.push_str(&declaration);
        output.push('\n');
    }
    output
}

#[test]
fn bindings_are_current() {
    assert_eq!(
        typescript(),
        include_str!("../../../apps/web/src/api/generated/index.ts")
    );
}
