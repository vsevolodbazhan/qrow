use super::{
    Cancellation, Completion, Connector, MetadataRequest, QueryError, QueryState, Secret, Session,
    sasl, t_c_l_i_service::*, wait_for_completion,
};
use crate::sync::LockExt as _;
use crate::{
    model::{Authentication, Batch, Column, MAX_RESULT_BYTES, MAX_RESULT_ROWS, Profile, Row},
    tls::Trust,
};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// Opens HiveServer2 sessions. `trust` verifies the servers of TLS connections.
#[derive(Clone, Debug, Default)]
pub struct HiveConnector {
    pub trust: Trust,
}

impl HiveConnector {
    pub fn new(trust: Trust) -> Self {
        Self { trust }
    }
}

/// Whether an error is a read or write that did not finish in time.
fn is_timeout(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<thrift::Error>(),
            Some(thrift::Error::Transport(transport))
                if transport.kind == thrift::TransportErrorKind::TimedOut
        ) || cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut)
    })
}

/// Names the setup step of a failure. A timeout during setup usually means
/// that Kyuubi still starts the engine, so the message says that. `timeout`
/// is the response timeout of the connection. `hint`
/// follows the step when the server reported an error.
fn setup_error(
    error: anyhow::Error,
    step: &str,
    hint: Option<&str>,
    timeout: Duration,
) -> anyhow::Error {
    if is_timeout(&error) {
        return anyhow::anyhow!(
            "Kyuubi did not answer within {} seconds when Qrow tried to {step}. A new Spark engine can take several minutes to start. Run the query again later, raise Response timeout in the connection, or ask the Kyuubi administrators to check the engine logs.",
            timeout.as_secs()
        );
    }
    match hint {
        Some(hint) => error.context(format!("Could not {step}. {hint}")),
        None => error.context(format!("Could not {step}")),
    }
}

struct ConnectionFailure {
    message: String,
    details: Option<ErrorDetails>,
}

impl std::fmt::Display for ConnectionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}

impl std::fmt::Debug for ConnectionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionFailure")
            .field("message", &self.message)
            .field("details", &self.details)
            .finish()
    }
}

impl std::error::Error for ConnectionFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.details
            .as_ref()
            .map(|details| details as &(dyn std::error::Error + 'static))
    }
}

impl std::fmt::Display for ErrorDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::fmt::Debug for ErrorDetails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ErrorDetails {}

struct ErrorDetails(String);
struct Credentials {
    profile: Profile,
    secret: Secret,
    trust: Trust,
    authenticated_secret: Mutex<Option<Arc<Zeroizing<String>>>>,
}

impl Credentials {
    /// Authenticates a new transport. A sign-in supplies a token that is
    /// valid now, for the identity that opened the session.
    fn connect(&self) -> Result<sasl::Client> {
        self.connect_controlled().map(|(client, _)| client)
    }

    fn connect_controlled(&self) -> Result<(sasl::Client, Arc<sasl::Abort>)> {
        self.connect_registered(&super::ConnectionControl::default())
    }

    fn connect_registered(
        &self,
        control: &super::ConnectionControl,
    ) -> Result<(sasl::Client, Arc<sasl::Abort>)> {
        control.check()?;
        let profile = &self.profile;
        let token = matches!(profile.authentication, Authentication::Oidc { .. });
        ensure!(
            matches!(self.secret, Secret::Token(_)) == token,
            "The credentials do not match the authentication of the connection"
        );
        let secret = self.secret.value()?;
        let endpoint = sasl::Endpoint {
            host: &profile.host,
            port: profile.port,
            tls: profile.tls.then_some(&self.trust),
            read_timeout: profile.lifecycle.response_timeout(),
        };
        control.check()?;
        sasl::connect_registered(&endpoint, &profile.username, &secret, |socket| {
            control.register(socket)
        }).inspect(|_| {
            *self.authenticated_secret.lock_unpoisoned() = Some(Arc::new(secret.clone()));
        }).map_err(|error| {
            if error.downcast_ref::<sasl::Rejected>().is_none() {
                return error;
            }
            let advice = if token {
                format!(
                    "Kyuubi did not accept the access token for the database account \"{}\". The account may not be available to the signed-in identity, or the server may not accept access tokens.",
                    profile.username
                )
            } else {
                "Check the username, password, and server authentication mode.".to_owned()
            };
            error.context(advice)
        })
    }
}

struct Cancel {
    credentials: Arc<Credentials>,
    handle: TOperationHandle,
    abort: Arc<sasl::Abort>,
    secret: Arc<Zeroizing<String>>,
    transport: Mutex<CancelTransport>,
}

#[derive(Default)]
struct CancelTransport {
    aborted: bool,
    socket: Option<Arc<sasl::Abort>>,
}

impl Cancellation for Cancel {
    fn abort_transport(&self) {
        self.abort.shutdown();
        let mut transport = self.transport.lock_unpoisoned();
        transport.aborted = true;
        if let Some(socket) = &transport.socket {
            socket.shutdown();
        }
    }
    fn cancel_with_deadline(&self, deadline: Instant) -> Result<()> {
        let _memory = crate::export::budget::GLOBAL.acquire(crate::export::budget::MIB)?;
        let profile = &self.credentials.profile;
        let endpoint = sasl::Endpoint {
            host: &profile.host,
            port: profile.port,
            tls: profile.tls.then_some(&self.credentials.trust),
            read_timeout: deadline.saturating_duration_since(Instant::now()),
        };
        // Use the session's authenticated credential within the cleanup deadline.
        // An expired token can fail cancellation; the worker then discards the session.
        let mut client = sasl::connect_deadline(
            &endpoint,
            &profile.username,
            &self.secret,
            self.abort.peer()?,
            deadline,
            |socket| {
                let mut transport = self.transport.lock_unpoisoned();
                ensure!(!transport.aborted, "Cancellation cleanup deadline passed");
                transport.socket = Some(socket);
                Ok(())
            },
        )?;
        check(
            client
                .cancel_operation(TCancelOperationReq::new(self.handle.clone()))?
                .status,
        )
    }
    fn cancel(&self) -> Result<()> {
        // A separate authenticated transport keeps CancelOperation independent of blocked fetching/polling.
        let mut client = self.credentials.connect()?;
        check(
            client
                .cancel_operation(TCancelOperationReq::new(self.handle.clone()))?
                .status,
        )
    }
}

pub struct HiveSession {
    client: sasl::Client,
    credentials: Arc<Credentials>,
    session: Option<TSessionHandle>,
    operation: Option<TOperationHandle>,
    preview_operation: Option<TOperationHandle>,
    preview_transfer: Option<(bool, usize)>,
    column_count: usize,
    abort: Arc<sasl::Abort>,
    transfer: crate::model::transfer::TransferSettings,
    exporting: bool,
    widest_row: usize,
}

impl Connector for HiveConnector {
    fn connect(&self, profile: &Profile, secret: Secret) -> Result<Box<dyn Session>> {
        self.connect_controlled(profile, secret, &super::ConnectionControl::default())
    }

    fn connect_controlled(
        &self,
        profile: &Profile,
        secret: Secret,
        control: &super::ConnectionControl,
    ) -> Result<Box<dyn Session>> {
        control.check()?;
        profile.validate()?;
        let credentials = Arc::new(Credentials {
            profile: profile.clone(),
            secret,
            trust: self.trust.clone(),
            authenticated_secret: Mutex::new(None),
        });
        let timeout = profile.lifecycle.response_timeout();
        let (mut client, abort) = credentials.connect_registered(control)?;
        let opened = (|| -> Result<_> {
            let opened = client.open_session(TOpenSessionReq::new(
                TProtocolVersion::HIVE_CLI_SERVICE_PROTOCOL_V6,
                Some(profile.username.clone()),
                None,
                Some(profile.parameters.clone()),
            ))?;
            check(opened.status.clone())?;
            Ok(opened)
        })()
        .map_err(|error| setup_error(error, "open a session", None, timeout))?;
        let session = opened
            .session_handle
            .context("Kyuubi returned no session handle")?;
        let mut connection = HiveSession {
            client,
            credentials,
            session: Some(session),
            operation: None,
            preview_operation: None,
            preview_transfer: None,
            column_count: 0,
            abort,
            transfer: profile.transfer.settings(),
            exporting: false,
            widest_row: 1024,
        };
        let setup = (|| -> Result<()> {
            ensure!(
                opened.server_protocol_version.0 >= 5,
                "Kyuubi does not support columnar results (HiveServer2 protocol V6)"
            );
            let database = (|| -> Result<()> {
                connection.execute(&format!("USE `{}`", profile.database.replace('`', "``")))?;
                if wait_for_completion(&mut connection, None)? == Completion::Cancelled {
                    anyhow::bail!("Initial database selection was cancelled");
                }
                connection.close_operation()
            })();
            database.map_err(|error| {
                let step = format!("select the initial database \"{}\"", profile.database);
                let hint = "Check that it exists on this server, or change Initial database in the connection";
                setup_error(error, &step, Some(hint), timeout)
            })?;
            Ok(())
        })();
        if let Err(error) = setup {
            let _ = connection.close();
            return Err(error);
        }
        control.check()?;
        Ok(Box::new(connection))
    }
}

pub fn check(status: TStatus) -> Result<()> {
    if status.status_code == TStatusCode::SUCCESS_STATUS
        || status.status_code == TStatusCode::SUCCESS_WITH_INFO_STATUS
    {
        return Ok(());
    }
    let message = status
        .error_message
        .clone()
        .unwrap_or_else(|| format!("Kyuubi returned status {}", status.status_code.0));
    if status.status_code == TStatusCode::ERROR_STATUS {
        let connection_failure = status
            .sql_state
            .as_deref()
            .is_some_and(|state| state.starts_with("08"))
            || status
                .info_messages
                .iter()
                .flatten()
                .any(|info| is_session_failure(info));
        return Err(query_failure(
            message,
            status.info_messages.clone().unwrap_or_default(),
            status.sql_state.clone(),
            status.error_code,
            connection_failure,
        ));
    }
    anyhow::bail!(format_error(
        message,
        status.info_messages.unwrap_or_default(),
        status.sql_state,
        status.error_code,
    ))
}

fn is_session_failure(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "ttransportexception",
        "socket is closed by peer",
        "invalid sessionhandle",
        "invalid session handle",
        "session is closed",
    ]
    .iter()
    .any(|signature| message.contains(signature))
}

fn format_error(
    message: String,
    info_messages: Vec<String>,
    sql_state: Option<String>,
    error_code: Option<i32>,
) -> String {
    let mut formatted = message;
    if !info_messages.is_empty() {
        formatted.push_str("\nDiagnostics:\n");
        for info in info_messages {
            formatted.push_str(&info);
            formatted.push('\n');
        }
        formatted.pop();
    }
    if let Some(sql_state) = sql_state {
        formatted.push_str("\nSQL state: ");
        formatted.push_str(&sql_state);
    }
    if let Some(error_code) = error_code {
        formatted.push_str("\nError code: ");
        formatted.push_str(&error_code.to_string());
    }
    formatted
}

fn query_failure(
    message: String,
    info_messages: Vec<String>,
    sql_state: Option<String>,
    error_code: Option<i32>,
    connection_failure: bool,
) -> anyhow::Error {
    // Kyuubi can wrap a dead engine transport in a successful Thrift response.
    // Only query errors allow the worker to reuse the existing session.
    let primary = message.clone();
    let message = format_error(message, info_messages, sql_state, error_code);
    if connection_failure || is_session_failure(&message) {
        let details = (message != primary).then(|| ErrorDetails(message.clone()));
        anyhow::Error::new(ConnectionFailure {
            message: primary,
            details,
        })
    } else {
        QueryError::new(message).into()
    }
}

impl Session for HiveSession {
    fn transport_cancellation(&self) -> Option<Arc<dyn Cancellation>> {
        Some(self.abort.clone())
    }
    fn execute_keep_alive(&mut self, sql: &str) -> Result<Arc<dyn Cancellation>> {
        self.preview_operation = self.operation.take();
        self.preview_transfer = Some((self.exporting, self.widest_row));
        self.execute(sql)
    }

    fn close_keep_alive(&mut self) -> Result<()> {
        let result = self.close_operation();
        self.operation = self.preview_operation.take();
        if let Some((exporting, widest)) = self.preview_transfer.take() {
            self.exporting = exporting;
            self.widest_row = widest;
        }
        result
    }

    fn execute(&mut self, sql: &str) -> Result<Arc<dyn Cancellation>> {
        self.exporting = false;
        self.widest_row = 1024;
        self.close_operation()?;
        let response = self.client.execute_statement(TExecuteStatementReq::new(
            self.session.clone().context("Session is closed")?,
            sql.to_owned(),
            None,
            Some(true),
            None,
        ))?;
        check(response.status)?;
        self.start_operation(response.operation_handle)
    }

    fn configure_export(&mut self, transfer: &crate::model::transfer::Transfer) -> Result<()> {
        transfer.validate()?;
        self.transfer = transfer.settings();
        Ok(())
    }

    fn execute_export(&mut self, sql: &str) -> Result<Arc<dyn Cancellation>> {
        self.execute_export_controlled(sql, &super::ConnectionControl::default())
    }

    fn execute_export_controlled(
        &mut self,
        sql: &str,
        control: &super::ConnectionControl,
    ) -> Result<Arc<dyn Cancellation>> {
        self.close_operation()?;
        self.exporting = true;
        self.widest_row = 1024;
        let override_value = self
            .transfer
            .incremental_collect
            .value()
            .filter(|_| crate::model::transfer::incremental_override_applies(sql));
        let original = if override_value.is_some() {
            Some(self.incremental_setting(control)?)
        } else {
            None
        };
        // Kyuubi 1.12 captures incremental collect from Spark SQLConf when it
        // constructs the operation. Its statement overlay does not apply it.
        let submitted = (|| -> Result<_> {
            if let Some(value) = override_value {
                self.configuration_statement(
                    &format!("SET {}={value}", crate::model::transfer::INCREMENTAL_KEY),
                    false,
                    control,
                )?;
            }
            control.check()?;
            let response = self.client.execute_statement(TExecuteStatementReq::new(
                self.session.clone().context("Session is closed")?,
                sql.to_owned(),
                None,
                Some(true),
                None,
            ))?;
            check(response.status)?;
            self.start_operation(response.operation_handle)
        })();
        if let Some(original) = original {
            // Restoration must run even when submission or cancellation fails.
            // It has an independent operation handle, never the user handle.
            let restored = (|| -> Result<()> {
                let key = crate::model::transfer::INCREMENTAL_KEY;
                let statement = match &original {
                    Some(value) => format!("SET {key}={value}"),
                    None => format!("RESET {key}"),
                };
                let cleanup = super::ConnectionControl::default();
                self.configuration_statement(&statement, false, &cleanup)?;
                ensure!(
                    self.incremental_setting(&cleanup)? == original,
                    "Kyuubi did not restore the incremental collect setting"
                );
                Ok(())
            })();
            if let Err(error) = restored {
                self.abort.shutdown();
                return Err(ConnectionFailure {
                    message: "The export stopped because its temporary collect setting could not be restored. The session must reconnect; SQL will not run again automatically.".into(),
                    details: Some(ErrorDetails(error.to_string())),
                }.into());
            }
        }
        submitted
    }

    fn start_export_fetch(&mut self) -> Result<()> {
        self.exporting = true;
        Ok(())
    }

    fn export_fetch_rows(&self) -> usize {
        self.transfer.request_rows(self.widest_row)
    }

    fn execute_metadata(&mut self, request: &MetadataRequest) -> Result<Arc<dyn Cancellation>> {
        self.close_operation()?;
        let session = self.session.clone().context("Session is closed")?;
        // HiveServer2 reads names as patterns where `_` matches any character.
        // Spark does not apply an escape character in all versions, so Qrow
        // sends the names unchanged and the caller removes the extra rows.
        let (status, handle) = match request {
            MetadataRequest::Schemas => {
                let response = self
                    .client
                    .get_schemas(TGetSchemasReq::new(session, None, None))?;
                (response.status, response.operation_handle)
            }
            MetadataRequest::Relations { schema, relation } => {
                let response = self.client.get_tables(TGetTablesReq::new(
                    session,
                    None,
                    Some(schema.clone()),
                    Some(relation.clone().unwrap_or_else(|| "%".into())),
                    None,
                ))?;
                (response.status, response.operation_handle)
            }
            MetadataRequest::Columns { schema, relation } => {
                let response = self.client.get_columns(TGetColumnsReq::new(
                    session,
                    None,
                    Some(schema.clone()),
                    Some(relation.clone().unwrap_or_else(|| "%".into())),
                    Some("%".to_owned()),
                ))?;
                (response.status, response.operation_handle)
            }
        };
        check(status)?;
        self.start_operation(handle)
    }

    fn poll(&mut self) -> Result<QueryState> {
        let operation = self.operation.clone().context("No active operation")?;
        let response = self
            .client
            .get_operation_status(TGetOperationStatusReq::new(operation.clone(), Some(false)))?;
        let status = response.status.clone();
        check(status.clone())?;
        let state = response
            .operation_state
            .context("Kyuubi returned no operation state")?;
        if state == TOperationState::FINISHED_STATE {
            Ok(QueryState::Finished {
                has_results: response.has_result_set.unwrap_or(operation.has_result_set),
            })
        } else if state == TOperationState::CANCELED_STATE {
            Ok(QueryState::Cancelled)
        } else if state == TOperationState::ERROR_STATE || state == TOperationState::TIMEDOUT_STATE
        {
            let connection_failure = response
                .sql_state
                .as_deref()
                .or(status.sql_state.as_deref())
                .is_some_and(|state| state.starts_with("08"));
            Err(query_failure(
                response
                    .error_message
                    .unwrap_or_else(|| "Query failed or timed out".into()),
                status.info_messages.unwrap_or_default(),
                response.sql_state.or(status.sql_state),
                response.error_code.or(status.error_code),
                connection_failure,
            ))
        } else if state == TOperationState::CLOSED_STATE || state == TOperationState::UKNOWN_STATE {
            anyhow::bail!("The operation is no longer available on Kyuubi")
        } else {
            Ok(QueryState::Running)
        }
    }

    fn columns(&mut self) -> Result<Vec<Column>> {
        let response = self
            .client
            .get_result_set_metadata(TGetResultSetMetadataReq::new(
                self.operation.clone().context("No active operation")?,
            ))?;
        check(response.status)?;
        let schema = response
            .schema
            .context("Kyuubi returned no result schema")?;
        let columns: Vec<_> = schema
            .columns
            .into_iter()
            .map(|column| Column {
                name: column.column_name,
                data_type: type_label(&column.type_desc),
            })
            .collect();
        self.column_count = columns.len();
        self.widest_row = self.widest_row.max(
            self.column_count
                .saturating_mul(std::mem::size_of::<Option<String>>())
                .saturating_add(std::mem::size_of::<Row>()),
        );
        Ok(columns)
    }

    fn fetch(&mut self, count: usize) -> Result<Batch> {
        let count = count.min(if self.exporting {
            crate::model::transfer::MAX_FETCH_ROWS
        } else {
            1000
        });
        let response = self.client.fetch_results(TFetchResultsReq::new(
            self.operation.clone().context("No active operation")?,
            TFetchOrientation::FETCH_NEXT,
            count as i64,
            Some(0),
        ))?;
        check(response.status)?;
        let results = response.results.context("Kyuubi returned no row set")?;
        ensure!(
            results.binary_columns.is_none(),
            "Packed binary column results are unsupported by this protocol version"
        );
        ensure!(
            results.rows.is_empty(),
            "Expected columnar results from HiveServer2 protocol V6"
        );
        let rows = decode_columns_limited(
            results.columns.unwrap_or_default(),
            self.column_count,
            count,
            MAX_RESULT_BYTES,
        )?;
        for row in &rows {
            let bytes = row.capacity() * std::mem::size_of::<Option<String>>()
                + row.iter().flatten().map(String::capacity).sum::<usize>()
                + std::mem::size_of::<Row>();
            self.widest_row = self.widest_row.max(bytes);
        }
        // Older Hive-compatible servers report hasMoreRows=false even when more rows exist.
        // The worker uses an empty fetch as the end-of-results signal, like PyHive.
        Ok(Batch { rows })
    }

    fn close_operation(&mut self) -> Result<()> {
        if let Some(operation) = self.operation.take() {
            check(
                self.client
                    .close_operation(TCloseOperationReq::new(operation))?
                    .status,
            )?;
        }
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        let operation_result = if self.preview_operation.is_some() {
            let result = self.close_keep_alive();
            result.and(self.close_operation())
        } else {
            self.close_operation()
        };
        if let Some(session) = self.session.take() {
            check(
                self.client
                    .close_session(TCloseSessionReq::new(session))?
                    .status,
            )?;
        }
        operation_result
    }
}

impl HiveSession {
    fn configuration_statement(
        &mut self,
        sql: &str,
        read: bool,
        control: &super::ConnectionControl,
    ) -> Result<Vec<Row>> {
        control.check()?;
        let response = self.client.execute_statement(TExecuteStatementReq::new(
            self.session.clone().context("Session is closed")?,
            sql.to_owned(),
            None,
            Some(false),
            None,
        ))?;
        check(response.status)?;
        let handle = response
            .operation_handle
            .context("Kyuubi returned no configuration operation handle")?;
        let result = (|| -> Result<Vec<Row>> {
            control.check()?;
            let response = self
                .client
                .get_operation_status(TGetOperationStatusReq::new(handle.clone(), Some(false)))?;
            check(response.status)?;
            ensure!(
                response.operation_state == Some(TOperationState::FINISHED_STATE),
                "Kyuubi configuration statement failed: {}",
                response
                    .error_message
                    .unwrap_or_else(|| "operation did not finish".into())
            );
            if !read {
                return Ok(vec![]);
            }
            control.check()?;
            let response = self.client.fetch_results(TFetchResultsReq::new(
                handle.clone(),
                TFetchOrientation::FETCH_NEXT,
                4097,
                Some(0),
            ))?;
            check(response.status)?;
            let columns = response
                .results
                .context("Kyuubi returned no configuration result")?
                .columns
                .context("Kyuubi configuration result is not columnar")?;
            let rows = decode_columns_limited(columns, 2, 4096, 1024 * 1024)?;
            // Read to EOF so a setting beyond this bounded page is not missed.
            control.check()?;
            let response = self.client.fetch_results(TFetchResultsReq::new(
                handle.clone(),
                TFetchOrientation::FETCH_NEXT,
                1,
                Some(0),
            ))?;
            check(response.status)?;
            let columns = response
                .results
                .context("Kyuubi returned no configuration end result")?
                .columns
                .context("Kyuubi configuration end result is not columnar")?;
            ensure!(
                decode_columns_limited(columns, 2, 0, 1024)?.is_empty(),
                "Kyuubi configuration has too many settings"
            );
            Ok(rows)
        })();
        let closed = (|| -> Result<()> {
            check(
                self.client
                    .close_operation(TCloseOperationReq::new(handle))?
                    .status,
            )
        })();
        if let Err(error) = closed {
            self.abort.shutdown();
            return Err(ConnectionFailure {
                message: "The Kyuubi configuration operation could not close. The session must reconnect.".into(),
                details: Some(ErrorDetails(error.to_string())),
            }.into());
        }
        result
    }

    fn incremental_setting(
        &mut self,
        control: &super::ConnectionControl,
    ) -> Result<Option<String>> {
        let rows = self.configuration_statement("SET", true, control)?;
        let mut original = None;
        for row in rows {
            if row[0].as_deref() == Some(crate::model::transfer::INCREMENTAL_KEY) {
                let value = row[1]
                    .as_deref()
                    .context("Kyuubi returned an empty incremental collect setting")?;
                ensure!(
                    value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"),
                    "Kyuubi returned an invalid incremental collect setting"
                );
                ensure!(
                    original.is_none(),
                    "Kyuubi returned duplicate incremental collect settings"
                );
                original = Some(value.to_owned());
            }
        }
        Ok(original)
    }

    fn start_operation(
        &mut self,
        handle: Option<TOperationHandle>,
    ) -> Result<Arc<dyn Cancellation>> {
        let operation = handle.context("Kyuubi returned no operation handle")?;
        self.operation = Some(operation.clone());
        Ok(Arc::new(Cancel {
            credentials: self.credentials.clone(),
            handle: operation,
            abort: self.abort.clone(),
            secret: self
                .credentials
                .authenticated_secret
                .lock_unpoisoned()
                .as_ref()
                .context("No authenticated session credential")?
                .clone(),
            transport: Mutex::new(CancelTransport::default()),
        }))
    }
}

fn type_label(desc: &TTypeDesc) -> String {
    match desc.types.first() {
        Some(TTypeEntry::PrimitiveEntry(p)) => {
            let names = [
                "BOOLEAN",
                "TINYINT",
                "SMALLINT",
                "INT",
                "BIGINT",
                "FLOAT",
                "DOUBLE",
                "STRING",
                "TIMESTAMP",
                "BINARY",
                "ARRAY",
                "MAP",
                "STRUCT",
                "UNION",
                "USER",
                "DECIMAL",
                "NULL",
                "DATE",
                "VARCHAR",
                "CHAR",
                "INTERVAL YEAR MONTH",
                "INTERVAL DAY TIME",
                "TIMESTAMP LOCAL TZ",
            ];
            let name = names.get(p.type_.0 as usize).unwrap_or(&"UNKNOWN");
            if *name == "DECIMAL" {
                let integer = |key: &str| {
                    p.type_qualifiers
                        .as_ref()?
                        .qualifiers
                        .get(key)
                        .and_then(|value| {
                            if let TTypeQualifierValue::I32Value(value) = value {
                                Some(*value)
                            } else {
                                None
                            }
                        })
                };
                if let (Some(precision), Some(scale)) = (integer("precision"), integer("scale")) {
                    return format!("DECIMAL({precision},{scale})");
                }
            }
            (*name).to_owned()
        }
        Some(TTypeEntry::ArrayEntry(_)) => "ARRAY".into(),
        Some(TTypeEntry::MapEntry(_)) => "MAP".into(),
        Some(TTypeEntry::StructEntry(_)) => "STRUCT".into(),
        _ => "UNKNOWN".into(),
    }
}

pub fn decode_columns(columns: Vec<TColumn>, expected: usize) -> Result<Vec<Row>> {
    decode_columns_limited(columns, expected, MAX_RESULT_ROWS, MAX_RESULT_BYTES)
}

fn decode_columns_limited(
    columns: Vec<TColumn>,
    expected: usize,
    max_rows: usize,
    max_bytes: usize,
) -> Result<Vec<Row>> {
    if columns.is_empty() {
        return Ok(vec![]);
    }
    ensure!(
        columns.len() == expected,
        "Result column count does not match schema"
    );
    let mut length = None;
    let mut bytes = 0usize;
    // The text of each double column, formatted once while its size counts.
    let mut doubles: Vec<Option<Vec<String>>> = Vec::with_capacity(columns.len());
    // Check shape and expanded storage before allocating rows or formatting binary values.
    for column in &columns {
        let mut formatted = None;
        macro_rules! measure {
            ($c:expr, $size:expr) => {{
                let c = $c;
                ensure!(
                    c.values.len() <= max_rows,
                    "Kyuubi returned more rows than requested"
                );
                if let Some(length) = length {
                    ensure!(
                        c.values.len() == length,
                        "Result columns have inconsistent lengths"
                    );
                } else {
                    length = Some(c.values.len());
                }
                for (i, value) in c.values.iter().enumerate() {
                    if !is_null(&c.nulls, i) {
                        bytes = bytes
                            .checked_add(($size)(value))
                            .context("Decoded result size overflow")?;
                        ensure!(bytes <= max_bytes, "Decoded result exceeds memory limit");
                    }
                }
            }};
        }
        match column {
            TColumn::BoolVal(c) => measure!(c, |v: &bool| if *v { 4 } else { 5 }),
            TColumn::ByteVal(c) => measure!(c, |v: &i8| integer_length(i64::from(*v))),
            TColumn::I16Val(c) => measure!(c, |v: &i16| integer_length(i64::from(*v))),
            TColumn::I32Val(c) => measure!(c, |v: &i32| integer_length(i64::from(*v))),
            TColumn::I64Val(c) => measure!(c, |v: &i64| integer_length(*v)),
            TColumn::DoubleVal(c) => {
                let mut texts = Vec::with_capacity(c.values.len());
                measure!(c, |v: &thrift::OrderedFloat<f64>| {
                    let text = v.to_string();
                    let size = text.capacity();
                    texts.push(text);
                    size
                });
                formatted = Some(texts);
            }
            TColumn::StringVal(c) => measure!(c, |v: &String| v.capacity()),
            TColumn::BinaryVal(c) => {
                measure!(c, |v: &Vec<u8>| v.len().saturating_mul(2).saturating_add(2))
            }
        }
        doubles.push(formatted);
    }
    let length = length.unwrap_or(0);
    let row_bytes = expected
        .checked_mul(std::mem::size_of::<Option<String>>())
        .and_then(|size| size.checked_add(std::mem::size_of::<Row>()))
        .and_then(|size| size.checked_mul(length))
        .context("Decoded result size overflow")?;
    ensure!(
        bytes
            .checked_add(row_bytes)
            .is_some_and(|bytes| bytes <= max_bytes),
        "Decoded result exceeds memory limit"
    );
    let mut rows: Vec<Row> = (0..length).map(|_| Vec::with_capacity(expected)).collect();
    for (column, formatted) in columns.into_iter().zip(doubles) {
        macro_rules! append {
            ($c:expr, $format:expr) => {{
                let c = $c;
                for (i, (row, value)) in rows.iter_mut().zip(c.values).enumerate() {
                    row.push(if is_null(&c.nulls, i) {
                        None
                    } else {
                        Some(($format)(value))
                    });
                }
            }};
        }
        match column {
            TColumn::BoolVal(c) => append!(c, |v: bool| if v {
                "true".to_owned()
            } else {
                "false".to_owned()
            }),
            TColumn::ByteVal(c) => append!(c, |v: i8| integer_text(i64::from(v))),
            TColumn::I16Val(c) => append!(c, |v: i16| integer_text(i64::from(v))),
            TColumn::I32Val(c) => append!(c, |v: i32| integer_text(i64::from(v))),
            TColumn::I64Val(c) => append!(c, integer_text),
            TColumn::DoubleVal(c) => {
                let mut texts = formatted.unwrap_or_default().into_iter();
                append!(c, |_| texts.next().unwrap_or_default())
            }
            TColumn::StringVal(c) => append!(c, |v| v),
            TColumn::BinaryVal(c) => append!(c, hex_encode),
        }
    }
    Ok(rows)
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex_encode(bytes: Vec<u8>) -> String {
    let mut out = Vec::with_capacity(2 + bytes.len() * 2);
    out.extend_from_slice(b"0x");
    for b in bytes {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0x0f) as usize]);
    }
    // All bytes are valid ASCII hex digits.
    String::from_utf8(out).expect("hex digits are valid UTF-8")
}

// Preflight integer storage without formatting each value twice.
fn integer_length(value: i64) -> usize {
    let magnitude = value.unsigned_abs();
    let digits = if magnitude == 0 {
        1
    } else {
        magnitude.ilog10() as usize + 1
    };
    digits + usize::from(value < 0)
}

fn integer_text(value: i64) -> String {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut mag = value.unsigned_abs();
    if mag == 0 {
        return "0".to_owned();
    }
    while mag > 0 {
        i -= 1;
        buf[i] = b'0' + (mag % 10) as u8;
        mag /= 10;
    }
    if value < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    std::str::from_utf8(&buf[i..])
        .expect("ASCII digits are valid UTF-8")
        .to_owned()
}

fn is_null(nulls: &[u8], index: usize) -> bool {
    nulls
        .get(index / 8)
        .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_schema_keeps_precision_and_scale_qualifiers() {
        let qualifiers = TTypeQualifiers::new(
            [
                ("precision".into(), TTypeQualifierValue::I32Value(38)),
                ("scale".into(), TTypeQualifierValue::I32Value(18)),
            ]
            .into(),
        );
        let primitive = TPrimitiveTypeEntry::new(TTypeId::DECIMAL_TYPE, Some(qualifiers));
        assert_eq!(
            type_label(&TTypeDesc::new(vec![TTypeEntry::PrimitiveEntry(primitive)])),
            "DECIMAL(38,18)"
        );
        let primitive = TPrimitiveTypeEntry::new(TTypeId::DECIMAL_TYPE, None);
        assert_eq!(
            type_label(&TTypeDesc::new(vec![TTypeEntry::PrimitiveEntry(primitive)])),
            "DECIMAL"
        );
    }

    #[test]
    fn reject_excess_rows_and_binary_expansion_before_building_preview() {
        let columns = vec![TColumn::BinaryVal(TBinaryColumn::new(
            vec![vec![7; 32]],
            vec![],
        ))];
        assert!(
            decode_columns_limited(columns.clone(), 1, 0, 1024)
                .unwrap_err()
                .to_string()
                .contains("more rows than requested")
        );
        assert!(
            decode_columns_limited(columns.clone(), 1, 1, 64)
                .unwrap_err()
                .to_string()
                .contains("memory limit")
        );
        let rows = decode_columns_limited(columns, 1, 1, 114).unwrap();
        assert_eq!(
            rows[0][0].as_deref(),
            Some(format!("0x{}", "07".repeat(32)).as_str())
        );
    }

    #[test]
    fn doubles_and_booleans_decode_once_with_their_nulls() {
        use crate::connector::t_c_l_i_service::{TBoolColumn, TDoubleColumn};
        let doubles = TColumn::DoubleVal(TDoubleColumn::new(
            vec![1.5.into(), 0.0.into(), (-2.25).into()],
            vec![0b010],
        ));
        let booleans = TColumn::BoolVal(TBoolColumn::new(vec![true, false, true], vec![0b100]));
        assert_eq!(
            decode_columns(vec![doubles, booleans], 2).unwrap(),
            vec![
                vec![Some("1.5".into()), Some("true".into())],
                vec![None, Some("false".into())],
                vec![Some("-2.25".into()), None],
            ]
        );
        // The size of a boolean is its text: 5 bytes for `false`.
        let row = std::mem::size_of::<Row>() + std::mem::size_of::<Option<String>>();
        let booleans = || vec![TColumn::BoolVal(TBoolColumn::new(vec![false], vec![]))];
        assert!(decode_columns_limited(booleans(), 1, 1, row + 4).is_err());
        assert!(decode_columns_limited(booleans(), 1, 1, row + 5).is_ok());
    }

    #[test]
    fn decode_budget_accounts_for_row_storage_and_ignores_null_payloads() {
        let columns = vec![TColumn::StringVal(TStringColumn::new(
            vec!["x".repeat(100)],
            vec![1],
        ))];
        assert!(decode_columns_limited(columns.clone(), 1, 1, 47).is_err());
        assert_eq!(
            decode_columns_limited(columns, 1, 1, 48).unwrap(),
            vec![vec![None]]
        );
    }

    #[test]
    fn integer_decode_reserves_exact_storage_at_signed_boundaries() {
        let values = vec![
            i64::MIN,
            i64::MAX,
            i32::MIN.into(),
            i32::MAX.into(),
            i16::MIN.into(),
            i16::MAX.into(),
            i8::MIN.into(),
            i8::MAX.into(),
            -10,
            -1,
            0,
            1,
            9,
            10,
        ];
        let columns = vec![TColumn::I64Val(TI64Column::new(values.clone(), vec![]))];
        let storage = values.len()
            * (std::mem::size_of::<Row>() + std::mem::size_of::<Option<String>>())
            + values
                .iter()
                .map(|value| value.to_string().len())
                .sum::<usize>();
        assert!(decode_columns_limited(columns.clone(), 1, values.len(), storage - 1).is_err());
        let rows = decode_columns_limited(columns, 1, values.len(), storage).unwrap();
        for (row, value) in rows.iter().zip(values) {
            let text = row[0].as_ref().unwrap();
            assert_eq!(text, &value.to_string());
            assert_eq!(text.capacity(), text.len());
        }
    }

    proptest::proptest! {
        #[test]
        fn integer_storage_matches_formatted_values(value: i64) {
            let text = integer_text(value);
            proptest::prop_assert_eq!(&text, &value.to_string());
            proptest::prop_assert_eq!(integer_length(value), text.capacity());
        }
    }

    #[test]
    fn wrapped_session_failures_do_not_preserve_the_connection() {
        for (message, state, info) in [
            ("Socket is closed by peer.", None, None),
            ("Invalid SessionHandle [id]", None, None),
            ("Invalid session handle", None, None),
            ("Session is closed", None, None),
            ("Connection lost", Some("08S01"), None),
            (
                "Error operating ExecuteStatement",
                None,
                Some(vec![
                    "org.apache.kyuubi.shaded.thrift.transport.TTransportException".into(),
                ]),
            ),
        ] {
            let error = check(TStatus::new(
                TStatusCode::ERROR_STATUS,
                info,
                state.map(str::to_owned),
                None,
                Some(message.to_owned()),
            ))
            .unwrap_err();
            assert!(error.downcast_ref::<QueryError>().is_none(), "{message}");
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn ordinary_sql_errors_preserve_the_connection() {
        for message in [
            "Syntax error",
            "Table not found",
            "Query failed or timed out",
        ] {
            let error = check(TStatus::new(
                TStatusCode::ERROR_STATUS,
                None,
                Some("42000".to_owned()),
                None,
                Some(message.to_owned()),
            ))
            .unwrap_err();
            assert!(error.downcast_ref::<QueryError>().is_some());
        }
    }

    #[test]
    fn server_diagnostics_are_kept_in_the_alternate_error_chain() {
        let error = check(TStatus::new(
            TStatusCode::ERROR_STATUS,
            Some(vec!["detail one".into(), "detail two".into()]),
            Some("42000".into()),
            Some(17),
            Some("Syntax error".into()),
        ))
        .unwrap_err();
        assert!(error.to_string().starts_with("Syntax error"));
        let complete = format!("{error:#}");
        assert!(complete.contains("detail one"));
        assert!(complete.contains("detail two"));
        assert!(complete.contains("SQL state: 42000"));
        assert!(complete.contains("Error code: 17"));
    }

    #[test]
    fn connection_failure_keeps_diagnostics_without_changing_its_classification() {
        let error = check(TStatus::new(
            TStatusCode::ERROR_STATUS,
            Some(vec!["transport detail".into()]),
            Some("08S01".into()),
            Some(17),
            Some("Connection lost".into()),
        ))
        .unwrap_err();
        assert!(error.downcast_ref::<QueryError>().is_none());
        assert_eq!(error.to_string(), "Connection lost");
        let complete = format!("{error:#}");
        assert!(complete.contains("transport detail"));
        assert!(complete.contains("SQL state: 08S01"));
        assert!(complete.contains("Error code: 17"));
    }

    #[test]
    fn null_bitmap_and_binary_and_decimal_remain_exact() {
        let rows = decode_columns(
            vec![
                TColumn::StringVal(TStringColumn::new(
                    vec!["123456789.123456789".into(), "".into()],
                    vec![2],
                )),
                TColumn::BinaryVal(TBinaryColumn::new(vec![vec![0, 255, 128], vec![]], vec![0])),
            ],
            2,
        )
        .unwrap();
        assert_eq!(
            rows[0],
            vec![Some("123456789.123456789".into()), Some("0x00ff80".into())]
        );
        assert_eq!(rows[1], vec![None, Some("0x".into())]);
    }
    #[test]
    fn rejects_ragged_results() {
        assert!(
            decode_columns(
                vec![
                    TColumn::StringVal(TStringColumn::new(vec!["a".into()], vec![])),
                    TColumn::StringVal(TStringColumn::new(vec![], vec![])),
                ],
                2
            )
            .is_err()
        );
    }
}
