---
title: How to let an AI agent log in on a phone without seeing your password
seo: Let an AI agent log in on a phone without seeing your password
nav: Passwords
meta: Three ways to keep a password from an AI agent that uses your phone: type it yourself, replay a saved login, or use secret. What each one hides.
description: Type it yourself, or replay a saved login that reads the password from an environment variable. What phonedriver hides, and what it does not.
updated: 2026-12-01
date: 2026-12-01
---

To keep a password from an AI agent, do not give it to the model. Type it on the phone yourself, or have phonedriver replay a saved login that reads the password from an environment variable. Passing it with `secret` keeps it out of logs, but the model has already read it.

| | Does the model see the password? | In phonedriver's logs, traces and replies? |
|---|---|---|
| You type it on the phone | No | No |
| `replay` reads it from the environment | No, unless it can read that environment | No |
| The agent types it with MCP `secret: true` | Yes, you gave it to the model | No, it shows as `•••` |
| The agent types it without `secret` | Refused in a password or one-time code field | No |

## Type it yourself

Tell the agent to stop at the login screen, sign in on the phone, then tell it to go on. This is the safest of the three, and the one to use for a bank, an email account or a one-time code.

## Replay a saved login

Log in once with a throwaway test account and save the steps:

```console
$ phonedriver save login.steps
saved 3 steps to login.steps
1. tap "Sign in"
2. type secret $PHONEDRIVER_SECRET_1 into "Password"
3. tap "Continue"
```

The file has no password in it, only the variable's name. Then run it from your own terminal with the real one:

```sh
export PHONEDRIVER_SECRET_1
read -rs PHONEDRIVER_SECRET_1
phonedriver replay login.steps
unset PHONEDRIVER_SECRET_1
```

With MCP, set the variable in the server's `env`, never in a tool argument. In CI, use a [repository secret](/docs/replay-in-ci/#logins-and-fresh-data). A replay types a secret only into a password or one-time code field.

## Limits

- **An agent with a shell can read what you can read.** If the password is in a config file or in the environment the agent runs in, it can be printed. Run the replay from a terminal the agent does not have.
- **A screenshot shows what the phone shows.** A field that displays the password shows it in a picture too.
- **Unlabelled one-time code boxes are not recognised.** The refusal goes by the field's type and words.
- **On a Mac over Wi-Fi, iPhone traffic is not encrypted**, secret text included. Use the cable ([why](/docs/iphone/)).

The rules are in [the approval guard page](/docs/approval-guard/#passwords-and-one-time-codes).
