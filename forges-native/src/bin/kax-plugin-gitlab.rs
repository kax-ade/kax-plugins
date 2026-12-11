use kax_plugin_forges::{Forge, ForgePlugin};
use kax_plugin_sdk::serve;

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ForgePlugin::new(Forge::GitLab)).await {
        eprintln!("kax-plugin-gitlab exited with error: {err}");
        std::process::exit(1);
    }
}
