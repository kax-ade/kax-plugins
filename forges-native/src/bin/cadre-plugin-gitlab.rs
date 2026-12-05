use cadre_plugin_forges::{Forge, ForgePlugin};
use cadre_plugin_sdk::serve;

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ForgePlugin::new(Forge::GitLab)).await {
        eprintln!("cadre-plugin-gitlab exited with error: {err}");
        std::process::exit(1);
    }
}
