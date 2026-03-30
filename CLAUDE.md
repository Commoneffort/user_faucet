# User Faucet Economy — Project Memory
Author: Owl of Atena
Created: 2026-03-30

---

## What this project is

A native XNT faucet economy program for **human users** on X1 mainnet (Solana fork).
Users claim a one-time airdrop of 0.21 XNT in a **single transaction** — no relay required.
The pool PDA pays for the User PDA rent via `invoke_signed`. Users repay 0.2625 XNT
(principal + 25% revenue share) back to the pool. Referral bonuses (10% of claim =
0.021 XNT) are reserved at claim time and paid to the referrer when the referred user
fully repays their debt.

Differs from `agent_faucet_economy` (which requires a relay for zero-balance agents) by
combining register+claim into one instruction (`claim_user_airdrop`) where the pool pays
User PDA rent. Human users are expected to have a small amount of XNT for the tx fee.

Economics simulation (10 XNT pool, 55%+ repayment rate): all 100 users served.
At 100% repayment, pool grows to 23.2 XNT.

---

## Deployment status: LIVE on X1 Mainnet

| Item | Value |
|---|---|
| Program ID | `stskNxdsPZ9ZgPYrfYaxZGT8325naiVKGfyM53oKTr2` |
| IDL account | `GMWsvt3msqwEu6PSPAHWPLEdaTmgV7DDs8aosR5iNSwY` |
| Pool PDA | `49jLJR3F1h9nA4JNFwpkKg3yJdPzouBPeXPzvKgDPufD` |
| Authority | `DtZz8J1VHtVkAUBvKsh5oibb3wVeqn3B3EHR3unXnRkh` |
| Deployed | 2026-03-30 |
| Pool funded | 5 XNT |
| Claim amount | 0.04 XNT |

---

## Key constants (lib.rs)

```rust
CLAIM_AMOUNT            = 40_000_000    // 0.04 XNT — identity creation budget
REVENUE_SHARE_PERCENT   = 25            // debt = 0.05 XNT
REFERRAL_BONUS_PERCENT  = 10            // parent earns 0.004 XNT (at full repayment)
BASIS_POINTS            = 100           // percent denominator (÷100), NOT 10,000 bps
MAX_CLAIM_AMOUNT        = 1_000_000_000 // safety ceiling 1 XNT (future-proof if identity costs rise)
```

---

## File map

```
program/
  Anchor.toml                              cluster=mainnet, anchor_version=0.30.1
  Cargo.toml                               workspace, members=["programs/*"], resolver="2"
  rust-toolchain.toml                      channel="nightly"
  programs/user_faucet/
    Cargo.toml                             anchor-lang 0.30.1, features=[init-if-needed,idl-build]
    src/lib.rs                             v1 final — combined claim_user_airdrop, pool-as-payer
  idl/user_faucet.json                     v1 IDL (hand-written; address = REPLACE_WITH_NEW_PROGRAM_ID)

clients/python/
  faucet_cli.py                            CLI — init/fund/claim/repay/status/withdraw

PROMISE.md                                 on-chain promise text (also embedded in lib.rs)
```

---

## Instructions & discriminators

| Instruction | Discriminator |
|---|---|
| `initialize` | `[175, 175, 109, 31, 13, 152, 155, 237]` |
| `fund_faucet` | `[85, 161, 40, 227, 85, 213, 44, 199]` |
| `claim_user_airdrop` | `[227, 231, 105, 96, 126, 54, 249, 186]` |
| `repay_debt` | `[79, 200, 30, 15, 252, 22, 162, 8]` |
| `set_multisig` | `[251, 6, 245, 35, 115, 42, 77, 186]` |
| `withdraw_pool` | `[190, 43, 148, 248, 68, 5, 215, 136]` |

Account discriminators:

| Account | Discriminator |
|---|---|
| `User` | `[159, 117, 95, 227, 239, 151, 58, 236]` |
| `FaucetPool` | `[207, 23, 94, 142, 183, 251, 218, 116]` |

To recompute instruction discriminators:
```bash
python3 -c "import hashlib; print(list(hashlib.sha256(b'global:<name>').digest()[:8]))"
```

---

## Account structures

### FaucetPool (LEN = 146)
```
discriminator(8) authority(32) multisig Option<Pubkey>(1+32)
balance(8) total_distributed(8) total_repaid(8)
total_referral_paid(8) total_pending_referrals(8)
claim_amount(8) revenue_share_percent(8) referral_bonus_percent(8)
total_users(4) max_users(4) bump(1)
```

Note: LEN=146 (vs 142 in agent_faucet) due to additional `max_users: u32` field.

### User (LEN = 160)
```
discriminator(8) wallet(32) pool(32) parent Option<Pubkey>(1+32)
debt(8) total_claimed(8) total_repaid(8) referrals(4)
referral_earnings(8) referral_pending(8)
has_claimed(1) promise_acknowledged(1) registered_at(8) bump(1)
```

---

## PDA seeds

| PDA | Seeds |
|---|---|
| Pool | `[b"pool_v2", authority]` |
| User | `[b"user", wallet]` |

---

## Instruction accounts

### initialize
```
authority      Signer + mut
faucet_pool    PDA seeds=[b"pool_v2", authority]  init, writable
system_program
```
Args: `claim_amount: u64`, `max_users: u32` (0 = unlimited)

### claim_user_airdrop
```
wallet         Signer + mut   — pays ~5000 lamport tx fee, receives 0.21 XNT
user           UncheckedAccount, PDA seeds=[b"user", wallet]  mut
               (pool creates+funds via invoke_signed inside the instruction)
faucet_pool    PDA seeds=[b"pool_v2", authority]  mut
parent_user    Account<User>  optional
system_program
```
Args: `parent: Option<Pubkey>`

### repay_debt
```
wallet         Signer + mut   — sends XNT
user           PDA seeds=[b"user", wallet]        writable
faucet_pool    PDA seeds=[b"pool_v2", authority]  writable
parent_wallet  AccountInfo mut (optional, needed when referral_pending > 0)
parent_user    Account<User>  optional, writable
system_program
```
Args: `amount: u64`

### withdraw_pool
```
authority      Signer + mut   (must be pool.authority OR pool.multisig)
faucet_pool    PDA seeds=[b"pool_v2", authority]  writable
recipient      AccountInfo mut
```
Args: `amount: u64`

### set_multisig
```
authority      Signer + mut   (must be pool.authority)
faucet_pool    PDA seeds=[b"pool_v2", authority]  writable
```
Args: `multisig: Option<Pubkey>`

---

## Design notes

### Why UncheckedAccount for user PDA

`#[account(init)]` requires a `Signer` as payer. A PDA cannot be a top-level transaction
signer. Instead, `claim_user_airdrop` uses `UncheckedAccount` for the user PDA and creates
it manually via:

```rust
invoke_signed(
    &system_instruction::create_account(pool, user_pda, rent, User::LEN, program_id),
    accounts,
    &[
        &[b"pool_v2", authority, &[pool_bump]],
        &[b"user", wallet_key, &[user_bump]],
    ],
)?;
user_data.try_serialize(&mut &mut ctx.accounts.user.try_borrow_mut_data()?[..])?;
```

Both the pool PDA and user PDA sign the CPI via `invoke_signed`.

### max_users field

On-chain cap replaces relay's off-chain `.relay_reg_count` counter. Set to 0 for unlimited.
FaucetPool is 4 bytes larger than agent_faucet's FaucetPool (146 vs 142).

### No relay

The relay server (`relay_server.py`) from agent_faucet is not needed for user_faucet.
Eliminates the Relay-1 through Relay-5 attack surface.

---

## Deploy steps

```bash
# 1. Generate new program keypair
cd program
solana-keygen new --outfile target/deploy/user_faucet-keypair.json
# Note the program ID

# 2. Update declare_id! in programs/user_faucet/src/lib.rs
# Update [programs.mainnet] in Anchor.toml
# Update "address" in idl/user_faucet.json

# 3. Build
cargo build-sbf
# Do NOT use anchor build — anchor-syn 0.30.1 panics on proc_macro2::Span

# 4. Deploy
solana program deploy \
  --program-id target/deploy/user_faucet-keypair.json \
  --url https://rpc.mainnet.x1.xyz \
  target/deploy/user_faucet.so

# 5. Publish IDL
anchor idl upgrade \
  --filepath idl/user_faucet.json \
  --provider.cluster https://rpc.mainnet.x1.xyz \
  --provider.wallet ~/.config/solana/id.json \
  <NEW_PROGRAM_ID>

# 6. Initialize pool
python3 clients/python/faucet_cli.py init \
  --wallet ~/.config/solana/id.json \
  --claim-amount 40000000 \
  --max-users 0

# 7. Fund pool
python3 clients/python/faucet_cli.py fund \
  --wallet ~/.config/solana/id.json \
  --amount 10000000000
```

---

## Security

| ID | Vulnerability | Fix |
|---|---|---|
| CRIT-01 | Fake treasury bypass in repay_debt | repay_debt sends CPI to seed-validated pool, no treasury |
| CRIT-02 | Unconstrained pool in claim | user.pool stored at claim time, checked at repay |
| MED-01 | Referral bonus never paid | Paid at full debt repayment from reserved pool lamports |
| Audit-5 | withdraw could drain reserved referrals | amount <= pool.balance (excludes pending referrals) |
| Design | Relay attack surface | No relay — eliminated entirely |
| Design | Off-chain user cap | Replaced with on-chain max_users field |

---

## Known issues / gotchas

- **anchor build broken**: Use `cargo build-sbf` — anchor-syn 0.30.1 panics.
- **declare_id! placeholder**: `lib.rs` currently has `11111111111111111111111111111112`. Must be replaced before deploy.
- **Optional accounts in Anchor 0.30**: Anchor uses SystemProgram as sentinel for None. Clients pass SystemProgram pubkey when parent_user is not needed.
- **User needs ≥5000 lamports**: Pool pays PDA rent but user must pay the ~5000 lamport tx fee. This is intentional — human users have fiat on-ramps unlike autonomous agents.

---

## History

| Date | Change |
|---|---|
| 2026-03-30 | Copied from agent_faucet_economy, renamed agent→user throughout |
| 2026-03-30 | lib.rs: combined register+claim into `claim_user_airdrop`, pool-as-payer via invoke_signed |
| 2026-03-30 | FaucetPool: added max_users field, renamed total_agents→total_users |
| 2026-03-30 | IDL: updated discriminators, User account, max_users in initialize args |
| 2026-03-30 | Removed relay_server.py (not needed), removed lib_v2.rs |
