use kax_plugin_forges::{Forge, ForgePlugin};
use kax_plugin_sdk::serve;

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ForgePlugin::new(Forge::GitHub)).await {
        eprintln!("kax-plugin-github exited with error: {err}");
        std::process::exit(1);
    }
}
