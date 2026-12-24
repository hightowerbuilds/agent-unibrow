//! browser_sign_in (filling a saved login the agent never sees) and
//! browser_handoff (asking the user to take over).

use super::*;

impl Tool for SignIn {
    fn name(&self) -> &'static str {
        "browser_sign_in"
    }
    fn description(&self) -> &'static str {
        "Fill the sign-in form on the current page with a login the user saved in the app. You never see the \
         password; the app types it. Only works on the site the login was saved for. Pass username when the \
         site has more than one saved login. Then click the page's sign-in button (that asks the user first). \
         For two-step sign-ins, call it again on the password page."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"username": {"type": "string", "description": "Which saved login, if there are several."}},
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Stage
    }
    fn site_acted_on(&self, _: &Value) -> BoxFuture<'static, Option<String>> {
        scope::current_site(&self.0)
    }
    fn describe_call(&self, _: &Value) -> String {
        "Fill a saved login".into()
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["username"])?;
            let st = b.state().await?;
            let parsed = url::Url::parse(&st.url).ok();
            let host = parsed.as_ref().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
            // Passwords only go over encrypted connections (the local test
            // server aside).
            let local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
            if parsed.as_ref().map(|u| u.scheme()) != Some("https") && !local {
                return Err(format!(
                    "{} isn't a secure (https) page, so the app won't type a saved login into it. Ask the user to sign in (browser_handoff).",
                    site(&st.url)
                ));
            }
            let saved = crate::vault::for_host(&host);
            let login = match (input["username"].as_str(), saved.len()) {
                (_, 0) => {
                    return Err(format!(
                        "There's no saved login for {}. Ask the user to sign in (browser_handoff), or to save a login in Settings → Credentials.",
                        site(&st.url)
                    ))
                }
                (Some(u), _) => saved
                    .iter()
                    .find(|l| l.username.eq_ignore_ascii_case(u))
                    .cloned()
                    .ok_or_else(|| format!("No saved login “{u}” for this site."))?,
                (None, 1) => saved[0].clone(),
                (None, _) => {
                    let names: Vec<&str> = saved.iter().map(|l| l.username.as_str()).collect();
                    return Err(format!("Several saved logins for this site: {}. Say which username.", names.join(", ")));
                }
            };
            let user_field = b.login_field("user").await;
            let pw_field = b.login_field("pw").await;
            if user_field.is_none() && pw_field.is_none() {
                return Err("There's no sign-in form on this page.".into());
            }
            let mut filled = Vec::new();
            if let Some(id) = user_field {
                b.fill(id, &login.username).await?;
                filled.push(format!("username ({})", login.username));
            }
            if let Some(id) = pw_field {
                let login2 = login.clone();
                let password = tokio::task::spawn_blocking(move || crate::vault::password(&login2))
                    .await
                    .map_err(|e| e.to_string())??;
                // Reading the keyring takes a moment: make sure the page and
                // its password field are still the ones the login is for.
                let now = b.state().await?.url;
                if now != st.url || b.login_field("pw").await != Some(id) {
                    return Err("The page changed while the saved password was being fetched, so it wasn't typed. \
                                Call browser_sign_in again."
                        .into());
                }
                b.fill(id, &password).await?;
                filled.push("password".to_string());
            }
            let next = if pw_field.is_none() {
                " There's no password field yet: continue to the next step, then call browser_sign_in again."
            } else {
                " Now click the sign-in button."
            };
            b.after_action(
                format!("Filled the saved {} for {}.{next}", filled.join(" and "), login.site),
                format!("filled saved login for {}", login.site),
            )
            .await
        })
    }
}

impl Tool for Handoff {
    fn name(&self) -> &'static str {
        "browser_handoff"
    }
    fn description(&self) -> &'static str {
        "Hand the page to the user for something only they should do: sign in without a saved login, enter a \
         verification or two-factor code, solve a CAPTCHA, or make a choice. Shows them your message and waits \
         until they click Done (up to 15 minutes), then returns the page as it is."
    }
    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"message": {"type": "string", "description": "What you need them to do, in one sentence."}},
            "required": ["message"],
            "additionalProperties": false
        })
    }
    fn effect(&self) -> Effect {
        Effect::Read
    }
    fn describe_call(&self, input: &Value) -> String {
        format!("Ask the user: {}", input["message"].as_str().unwrap_or(""))
    }
    fn call(&self, input: Value) -> BoxFuture<'static, ToolResult> {
        let b = self.0.clone();
        Box::pin(async move {
            check_keys(&input, &["message"])?;
            let message = arg_str(&input, "message")?.to_string();
            let done = b.bridge.handoff(message.clone(), Duration::from_secs(15 * 60)).await?;
            if !done {
                return Err(format!("The user chose not to do this now: {message}"));
            }
            b.after_action("The user says they're done.".into(), "user finished handoff".into()).await
        })
    }
}
