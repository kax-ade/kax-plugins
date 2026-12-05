use cadre_plugin_forges::{Forge, ForgePlugin};
use cadre_plugin_sdk::serve;

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ForgePlugin::new(Forge::GitHub)).await {
        eprintln!("cadre-plugin-github exited with error: {err}");
        std::process::exit(1);
    }
}
