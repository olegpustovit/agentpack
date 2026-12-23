#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod apple;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod chat_text;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod desktop;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod drafts;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod image_worker;
#[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
#[path = "perf/idle.rs"]
mod idle;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod launch;
#[cfg(target_os = "linux")]
mod linux_links;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod live_view;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod network;
#[cfg(all(any(target_os = "macos", target_os = "ios", target_os = "linux"), feature = "counting"))]
mod perf_chat;
#[cfg(all(target_os = "macos", feature = "counting"))]
mod perf;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod runtime;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod session_visibility;
mod session_actions;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod startup;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod terminal_live;
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
mod system_data;

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn run() -> Result<(), String> {
    let mut smoke = false;
    let mut initial_route = None;
    #[cfg(target_os = "linux")]
    let mut initial_url = None;
    #[cfg(feature = "fixtures")]
    let mut fixtures = false;
    #[cfg(not(feature = "fixtures"))]
    let fixtures = false;
    #[cfg(all(target_os = "macos", feature = "counting"))]
    let mut performance = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("--smoke") => smoke = true,
            Some(url) if url.starts_with("agentpack://") => {
                initial_route = Some(desktop::deep_link(url).ok_or("Invalid Agentpack link")?);
                #[cfg(target_os = "linux")]
                {
                    initial_url = Some(url.to_owned());
                }
            }
            #[cfg(feature = "fixtures")]
            Some("--fixtures") => fixtures = true,
            #[cfg(not(feature = "fixtures"))]
            Some("--fixtures") => {
                return Err("Fixtures require a development build: run make app-build APP_FEATURES=fixtures".into());
            }
            #[cfg(all(target_os = "ios", feature = "counting"))]
            Some("--performance-long-chat") => return perf_chat::run_ios(),
            #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "counting"))]
            Some("--performance-idle-600") => return idle::run(),
            #[cfg(all(target_os = "linux", feature = "counting"))]
            Some("--performance-chat-stream") => return perf_chat::chat_stream::run(),
            Some(flag) if flag.starts_with("--performance-") => {
                #[cfg(all(target_os = "macos", feature = "counting"))]
                {
                    performance = Some(match flag {
                        "--performance-check" => perf::Scenario::Check,
                        "--performance-idle-fixture" => perf::Scenario::IdleFixture,
                        "--performance-session-list" => perf::Scenario::SessionList,
                        "--performance-build-history" => perf::Scenario::History,
                        "--performance-history-prepend" => perf::Scenario::HistoryPrepend,
                        "--performance-new-session" => perf::Scenario::NewSession,
                        "--performance-browse-folders" => perf::Scenario::BrowseFolders,
                        "--performance-github-session" => perf::Scenario::GithubSession,
                        "--performance-start-packages" => perf::Scenario::StartPackages,
                        "--performance-chat-git" => perf::Scenario::ChatGit,
                        "--performance-chat-git-conflict" => perf::Scenario::ChatGitConflict,
                        "--performance-crew-dispatch" => perf::Scenario::CrewDispatch,
                        "--performance-session-visibility" => perf::Scenario::Visibility,
                        "--performance-palette" => perf::Scenario::Palette,
                        "--performance-session-menu" => perf::Scenario::SessionMenu,
                        "--performance-session-move" => perf::Scenario::SessionMove,
                        "--performance-loading" => perf::Scenario::Loading,
                        "--performance-gateway-claim" => perf::Scenario::Gateway("gateway-claim"),
                        "--performance-gateway-sign-in" => perf::Scenario::Gateway("gateway-sign-in"),
                        "--performance-gateway-unreachable" => perf::Scenario::Gateway("gateway-unreachable"),
                        "--performance-live-events-paused" => perf::Scenario::EventLoss,
                        "--performance-memory" => perf::Scenario::Memory,
                        "--performance-terminal" => perf::Scenario::Terminal,
                        "--performance-cold-start" => perf::Scenario::ColdStart { snapshot_first: false },
                        "--performance-cold-start-snapshot" => perf::Scenario::ColdStart { snapshot_first: true },
                        "--performance-chat-stream" => perf::Scenario::ChatStream,
                        "--performance-project-environment" => perf::Scenario::Project(app_ui::shell::project::Section::Environment),
                        "--performance-project-snapshots" => perf::Scenario::Project(app_ui::shell::project::Section::Snapshots),
                        "--performance-project-local-items" => perf::Scenario::Project(app_ui::shell::project::Section::LocalItems),
                        "--performance-project-packages" => perf::Scenario::Project(app_ui::shell::project::Section::Packages),
                        "--performance-project-apps" => perf::Scenario::Project(app_ui::shell::project::Section::Apps),
                        "--performance-usage" => perf::Scenario::Usage,
                        "--performance-machines" => perf::Scenario::Machines,
                        "--performance-machine" => perf::Scenario::Machine,
                        "--performance-older-machine" => perf::Scenario::OlderMachine,
                        "--performance-older-settings" => perf::Scenario::OlderSettings,
                        "--performance-older-vault" => perf::Scenario::OlderVault,
                        "--performance-system-retry" => perf::Scenario::SystemRetry,
                        "--performance-settings" => perf::Scenario::Settings,
                        "--performance-settings-push" => perf::Scenario::SettingsPush,
                        "--performance-settings-theme" => perf::Scenario::SettingsTheme,
                        "--performance-public-access" => perf::Scenario::PublicAccess,
                        "--performance-problems" => perf::Scenario::Problems(false),
                        "--performance-problem-detail" => perf::Scenario::Problems(true),
                        "--performance-vault" => perf::Scenario::Pane(app_ui::settings::Pane::Vault),
                        "--performance-vault-secret" => perf::Scenario::VaultSecret,
                        "--performance-vault-return" => perf::Scenario::VaultReturn,
                        "--performance-git-identities" => perf::Scenario::Pane(app_ui::settings::Pane::Git),
                        "--performance-connections" => perf::Scenario::Pane(app_ui::settings::Pane::Connections),
                        "--performance-omp" => perf::Scenario::Pane(app_ui::settings::Pane::Omp),
                        "--performance-omp-models" => perf::Scenario::OmpModels(false),
                        "--performance-older-omp-models" => perf::Scenario::OmpModels(true),
                        "--performance-older-new-session" => perf::Scenario::OlderNewSession,
                        "--performance-memory-ledger" => perf::Scenario::Pane(app_ui::settings::Pane::Memory),
                        "--performance-agents" => perf::Scenario::Crew("agents", "/agents"),
                        "--performance-crew" => perf::Scenario::Crew("crew", "/agents/crew"),
                        "--performance-crew-menu" => perf::Scenario::Crew("crew-menu", "/agents"),
                        "--performance-crew-thread" => perf::Scenario::Crew("crew-thread", "/agents/t/fixture-thread?context=fixture-agent"),
                        "--performance-crew-asks" => perf::Scenario::Crew("crew-asks", "/agents/t/fixture-thread"),
                        "--performance-crew-choice" => perf::Scenario::Crew("crew-choice", "/agents/t/fixture-thread"),
                        "--performance-crew-offline" => perf::Scenario::Crew("crew-offline", "/agents/t/fixture-thread"),
                        "--performance-crew-new-thread" => perf::Scenario::Crew("crew-new-thread", "/agents/new-thread?with=fixture-agent"),
                        "--performance-crew-agent" => perf::Scenario::Crew("crew-agent", "/agents/crew/fixture-agent?oauth_login=opaque"),
                        "--performance-crew-editor" => perf::Scenario::Crew("crew-editor", "/agents/crew/fixture-agent?edit=1"),
                        "--performance-fixture-chat-stream" => perf::Scenario::FixtureChatStream,
                        "--performance-fixture-long-chat-stream" => perf::Scenario::FixtureLongChatStream,
                        "--performance-mixed-chat-stream" => perf::Scenario::MixedChatStream,
                        "--performance-image-cache" => perf::Scenario::ImageCache,
                        "--performance-long-chat" => perf::Scenario::LongChat,
                        "--performance-fling" => perf::Scenario::Fling,
                        "--performance-text-typing" => perf::Scenario::TextTyping,
                        "--performance-composer-hints" => perf::Scenario::ComposerHints,
                        "--performance-requests" => perf::Scenario::Requests,
                        "--performance-chat-sign-in" => perf::Scenario::ChatSignIn,
                        "--performance-working" => perf::Scenario::Working,
                        "--performance-inspector" => perf::Scenario::Inspector,
                        "--performance-quick-look" => perf::Scenario::QuickLook,
                        "--performance-goal" => perf::Scenario::Goal,
                        "--performance-review" => perf::Scenario::Review,
                        "--performance-chat-transcript" => perf::Scenario::Transcript(false),
                        "--performance-chat-file" => perf::Scenario::Transcript(true),
                        _ => return Err(format!("Unknown performance option: {flag}")),
                    });
                }
                #[cfg(not(all(target_os = "macos", feature = "counting")))]
                return Err(
                    if cfg!(target_os = "ios") {
                        "The iOS long-chat probe requires an iOS counting build".into()
                    } else {
                        "Performance checks require a counting build: run make app-perf".into()
                    },
                );
            }
            _ => {}
        }
    }
    #[cfg(all(target_os = "macos", feature = "counting"))]
    if let Some(scenario) = performance {
        return perf::run(scenario, app_core::store::Store::default());
    }
    desktop::run(
        smoke,
        fixtures,
        initial_route,
        #[cfg(target_os = "linux")]
        initial_url.as_deref(),
    )
}

fn main() -> std::process::ExitCode {
    // SDL otherwise locks an iPhone window to the orientation of its opening size, which is landscape.
    // First statement of main: no thread reads the environment yet.
    #[cfg(target_os = "ios")]
    std::env::set_var("SDL_ORIENTATIONS", "Portrait LandscapeLeft LandscapeRight");
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
    let result = run();
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    let result: Result<(), &str> = Err("the native host is available on macOS, iOS and Linux");

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Agentpack: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
