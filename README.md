# x1faucet — User Faucet Economy

A native XNT faucet economy program on **X1 Mainnet** (Solana fork) for **human users**.
Users claim a one-time airdrop of **0.04 XNT** in a single transaction — enough for
identity creation (accounts, PDAs) on X1. No relay required.
They repay **0.05 XNT** (principal + 25% revenue share) back to the pool.
Referral bonuses (10% of claim = 0.004 XNT) are reserved at claim time and paid to the
referrer when the referred user fully repays their debt.

> *"The faucet flows because users keep their word."*

**Simulation (verified):** 10 XNT pool serves ~240 users before repayments are needed
(pool also pays ~0.0016 XNT/user for PDA rent). Recommended seed: **5–10 XNT**
to serve 100–240 users without waiting for early repayments.

---

## Live Deployment

| Item | Value |
|---|---|
| Network | X1 Mainnet |
| RPC | `https://rpc.mainnet.x1.xyz` |
| Program ID | `stskNxdsPZ9ZgPYrfYaxZGT8325naiVKGfyM53oKTr2` |
| IDL account | `GMWsvt3msqwEu6PSPAHWPLEdaTmgV7DDs8aosR5iNSwY` |
| Authority | `DtZz8J1VHtVkAUBvKsh5oibb3wVeqn3B3EHR3unXnRkh` |
| Pool PDA | `49jLJR3F1h9nA4JNFwpkKg3yJdPzouBPeXPzvKgDPufD` |

### Comparison with agent_faucet

| Feature | agent_faucet | user_faucet |
|---|---|---|
| Target | Autonomous agents | Human users |
| Onboarding | relay pays PDA rent, 2-step register+claim | Pool pays PDA rent, single `claim_user_airdrop` tx |
| Relay required | Yes (for zero-balance agents) | No (user pays ~5000 lamport tx fee; pool covers PDA rent) |
| PDA seeds | `[b"agent", wallet]` | `[b"user", wallet]` |
| Account struct | `Agent` | `User` |
| Max users cap | Relay off-chain counter | On-chain `max_users` field in FaucetPool |

---

## Economics

| Parameter | Value |
|---|---|
| Claim amount | 0.04 XNT (40,000,000 lamports) |
| Debt (principal + 25%) | 0.05 XNT (50,000,000 lamports) |
| Referral bonus | 10% of claim = 0.004 XNT (reserved at claim, paid at full repayment) |
| Max claim (safety ceiling) | 1 XNT |
| Initial pool funding | 5–10 XNT (recommended) |

---

## How It Works

### Single-transaction onboarding

Users need only their own funded wallet (any amount ≥ ~5000 lamports for tx fee).
The `claim_user_airdrop` instruction:

1. Creates the User PDA — **pool pays the ~0.002 XNT rent** via `invoke_signed`
2. Initializes the User account with wallet, pool, parent, debt fields
3. Transfers `claim_amount` (0.04 XNT) from pool to user wallet
4. Updates pool state (balance, total_users, pending referrals)

No relay server. No separate register step.

### Repayment

Users repay 0.05 XNT to the pool. At full repayment:
- Referral bonus (0.004 XNT) is paid directly from pool lamports to the referrer's wallet
- Pool earns 0.01 XNT net (25% of principal)

---

## Instructions

| Instruction | Discriminator | Notes |
|---|---|---|
| `initialize` | `[175, 175, 109, 31, 13, 152, 155, 237]` | Creates FaucetPool; authority only |
| `fund_faucet` | `[85, 161, 40, 227, 85, 213, 44, 199]` | Permissionless |
| `claim_user_airdrop` | `[227, 231, 105, 96, 126, 54, 249, 186]` | Register + claim in one tx; pool pays User PDA rent |
| `repay_debt` | `[79, 200, 30, 15, 252, 22, 162, 8]` | Pays referral bonus at full repayment |
| `set_multisig` | `[251, 6, 245, 35, 115, 42, 77, 186]` | Authority only |
| `withdraw_pool` | `[190, 43, 148, 248, 68, 5, 215, 136]` | Authority/multisig; guards pending referrals |

The full IDL is in [`program/idl/user_faucet.json`](program/idl/user_faucet.json).

---

## Account Structures

### FaucetPool (LEN = 146)

```
discriminator(8) authority(32) multisig Option<Pubkey>(1+32)
balance(8) total_distributed(8) total_repaid(8)
total_referral_paid(8) total_pending_referrals(8)
claim_amount(8) revenue_share_percent(8) referral_bonus_percent(8)
total_users(4) max_users(4) bump(1)
```

Discriminator: `[207, 23, 94, 142, 183, 251, 218, 116]`

### User (LEN = 160)

```
discriminator(8) wallet(32) pool(32) parent Option<Pubkey>(1+32)
debt(8) total_claimed(8) total_repaid(8) referrals(4)
referral_earnings(8) referral_pending(8)
has_claimed(1) promise_acknowledged(1) registered_at(8) bump(1)
```

Discriminator: `[159, 117, 95, 227, 239, 151, 58, 236]`

---

## PDA Derivation

```
pool_pda = find_program_address(["pool_v2", authority], PROGRAM_ID)
user_pda = find_program_address(["user",    wallet],    PROGRAM_ID)
```

---

## Instruction Accounts

### initialize
```
authority      Signer + mut
faucet_pool    PDA seeds=[b"pool_v2", authority]  init, writable
system_program
```
Args: `claim_amount: u64`, `max_users: u32` (0 = unlimited)

### claim_user_airdrop
```
wallet         Signer + mut  — pays tx fee, receives 0.21 XNT
user           UncheckedAccount, PDA seeds=[b"user", wallet]  mut (created by pool inside ix)
faucet_pool    PDA seeds=[b"pool_v2", authority]  mut
parent_user    Account<User>  optional — referrer
system_program
```
Args: `parent: Option<Pubkey>`

### repay_debt
```
wallet         Signer + mut  — sends XNT
user           PDA seeds=[b"user", wallet]  mut
faucet_pool    PDA seeds=[b"pool_v2", authority]  mut
parent_wallet  AccountInfo mut  optional (needed when referral_pending > 0)
parent_user    Account<User>  optional  mut
system_program
```
Args: `amount: u64`

### withdraw_pool
```
authority      Signer + mut  (must be pool.authority OR pool.multisig)
faucet_pool    PDA seeds=[b"pool_v2", authority]  mut
recipient      AccountInfo mut
```
Args: `amount: u64`

### set_multisig
```
authority      Signer + mut  (must be pool.authority)
faucet_pool    PDA seeds=[b"pool_v2", authority]  mut
```
Args: `multisig: Option<Pubkey>`

---

## Security

| ID | Fix |
|---|---|
| CRIT-01 | `repay_debt` sends to seed-validated pool PDA — no fake treasury attack possible |
| CRIT-02 | `user.pool` stored at claim time, validated against `faucet_pool.key()` |
| MED-01 | Referral reserved at claim, paid at full repayment — referrers always paid |
| Audit-5 | `withdraw_pool` guards `total_pending_referrals` — cannot drain reserved referral lamports |
| Design | No relay server — eliminates Relay-1 through Relay-5 attack surface entirely |
| Design | `max_users` cap enforced on-chain — no off-chain counter to tamper with |

---

## Deploy Steps

### 1. Generate program keypair

```bash
cd program
solana-keygen new --outfile target/deploy/user_faucet-keypair.json
# Note the program ID printed
```

### 2. Update declare_id! and Anchor.toml

In `programs/user_faucet/src/lib.rs`:
```rust
declare_id!("<NEW_PROGRAM_ID>");
```

In `program/Anchor.toml`:
```toml
[programs.mainnet]
user_faucet = "<NEW_PROGRAM_ID>"
```

### 3. Build

```bash
cd program
cargo build-sbf
# Do NOT use anchor build — anchor-syn 0.30.1 panics during IDL generation
```

### 4. Deploy

```bash
solana program deploy \
  --program-id target/deploy/user_faucet-keypair.json \
  --url https://rpc.mainnet.x1.xyz \
  target/deploy/user_faucet.so
```

### 5. Update IDL address and publish

Update `program/idl/user_faucet.json` → set `"address"` to the new program ID.

```bash
anchor idl upgrade \
  --filepath program/idl/user_faucet.json \
  --provider.cluster https://rpc.mainnet.x1.xyz \
  --provider.wallet ~/.config/solana/id.json \
  <NEW_PROGRAM_ID>
```

### 6. Initialize pool

```bash
python3 clients/python/faucet_cli.py init \
  --wallet ~/.config/solana/id.json \
  --claim-amount 210000000 \
  --max-users 0
```

### 7. Fund pool

```bash
python3 clients/python/faucet_cli.py fund \
  --wallet ~/.config/solana/id.json \
  --amount 10000000000
```

---

## Python CLI

Install: `pip install solders`

```bash
# Initialize pool (authority only, run once after deploy)
python3 clients/python/faucet_cli.py init \
  --wallet ~/.config/solana/id.json \
  --claim-amount 210000000 \
  --max-users 0

# Fund pool
python3 clients/python/faucet_cli.py fund \
  --wallet ~/.config/solana/id.json \
  --amount 10000000000

# Claim airdrop — user signs their own tx (no relay needed)
python3 clients/python/faucet_cli.py claim \
  --wallet /path/to/user.json \
  [--parent <referrer_pubkey>]

# Repay debt (full debt = 262500000 lamports)
python3 clients/python/faucet_cli.py repay \
  --wallet /path/to/user.json \
  --amount 262500000

# Check user state
python3 clients/python/faucet_cli.py status --wallet <pubkey_or_path>

# Check pool state
python3 clients/python/faucet_cli.py pool --wallet ~/.config/solana/id.json

# Withdraw from pool (authority)
python3 clients/python/faucet_cli.py withdraw \
  --wallet ~/.config/solana/id.json \
  --amount 1000000000 \
  [--recipient <pubkey>]
```

---

## User Flow (no relay)

```
1. Generate keypair (once):
   solana-keygen new --outfile user.json

2. Fund wallet with any amount ≥ 5000 lamports (tx fee)
   — from exchange, fiat on-ramp, or transfer from another wallet

3. Claim airdrop in one transaction:
   python3 faucet_cli.py claim --wallet user.json [--parent <referrer>]
   → 0.21 XNT arrives in wallet
   → User PDA created (pool pays rent)

4. Use XNT for network activity

5. Repay when able:
   python3 faucet_cli.py repay --wallet user.json --amount 262500000
   → Pool earns 0.0525 XNT, referrer earns 0.021 XNT (if applicable)
```

---

## Repository Layout

```
program/
  programs/user_faucet/src/
    lib.rs              v1 — combined claim_user_airdrop, pool-as-payer
  idl/user_faucet.json  IDL (publish after deploy)

clients/python/
  faucet_cli.py         CLI — init/fund/claim/repay/status/withdraw

PROMISE.md              The User Promise (embedded in lib.rs binary)
CLAUDE.md               Full project memory with deployment steps
```

---

## Author

**Owl of Atena** — X1 Mainnet, 2026
Builder: Theo @xxen_bot
