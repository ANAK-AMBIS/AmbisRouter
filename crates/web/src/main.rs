mod api;
mod app;

use leptos::prelude::*;

fn main() {
    mount_to_body(|| view! { <app::App /> });
}
