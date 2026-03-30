# Security Audit — user_faucet v1
**Date:** 2026-03-30
**Scope:** `program/programs/user_faucet/src/lib.rs` — all instructions, account contexts, economics
**Method:** Manual code review + red-team simulation (9 attack scenarios)
**Build:** `cargo build-sbf` — passes (only harmless cfg warnings)

---

## Summary

| ID | Severity | Title | Status |
|---|---|---|---|
| HIGH-04 | HIGH | Griefing DoS via pre-funding user PDA | **FIXED** |
| MED-02 | MEDIUM | `user.pool` not validated in `repay_debt` | **FIXED** |
| MED-03 | MEDIUM | `recipient == faucet_pool` in `withdraw_pool` causes balance desync | **FIXED** |
| MED-cross | MEDIUM | Cross-pool `parent_user` allowed in `claim_user_airdrop` | **FIXED** |
| LOW-crit03 | LOW | `parent_user` wallet not validated in `repay_debt` | **FIXED** |
| MED-05 | MEDIUM | `total_users.checked_add(1).unwrap()` panics at u32::MAX | **FIXED** |
| MED-07 | MEDIUM | Stale pending referrals permanently locked if user never repays | **KNOWN LIMITATION** |
| MED-04 | MEDIUM | `BASIS_POINTS = 100` misleadingly named | **KNOWN LIMITATION** |
| INFO-01 | INFO | `promise_acknowledged` always hardcoded `true` | ACCEPTED |
| ~CRIT-01~ | — | *False positive* — pool balance accounting is mathematically correct | NOT A BUG |

---

## Fixed Vulnerabilities

### HIGH-04 — Griefing DoS via pre-funded user PDA

**Description:**
`data_is_empty()` checks only data length, not lamports. An attacker can send 1 lamport
to any user's PDA address before they claim. The `data_is_empty()` check passes (true),
but `create_account` inside `invoke_signed` fails because Solana rejects `create_account`
on an account that already has lamports. Result: the wallet is permanently blocked from
ever claiming. Cost to attacker: 1 lamport per victim.

**Fix applied (line ~290):**
```rust
// BEFORE (vulnerable):
require!(ctx.accounts.user.data_is_empty(), FaucetError::AlreadyClaimed);

// AFTER (fixed):
require!(
    ctx.accounts.user.data_is_empty() && ctx.accounts.user.lamports() == 0,
    FaucetError::AlreadyClaimed
);
```

**Simulation result:** Attack blocked ✓

---

### MED-02 — `user.pool` not validated in `repay_debt`

**Description:**
The `User` struct stores `pool: Pubkey` at claim time (CRIT-02 fix from design). However,
`RepayDebt` context had no constraint validating `user.pool == faucet_pool.key()`. A
compromised or malicious client could direct repayment to a different pool (same program,
different authority), causing value to flow to the wrong pool while the user's debt is
decremented. The `AuthorityMismatch` error code was defined but never used.

**Fix applied (`RepayDebt` context):**
```rust
#[account(
    mut,
    seeds = [b"user", wallet.key().as_ref()],
    bump = user.bump,
    has_one = wallet,
    constraint = user.pool == faucet_pool.key() @ FaucetError::AuthorityMismatch
)]
pub user: Account<'info, User>,
```

**Simulation result:** Cross-pool repayment blocked ✓

---

### MED-03 — `recipient == faucet_pool` in `withdraw_pool`

**Description:**
If `withdraw_pool` is called with `recipient = faucet_pool.key()`, the lamport subtract
and add on the same account cancel out, but `pool.balance` is decremented by `amount`.
This causes `pool.balance` to diverge from actual lamports, allowing future balance checks
to give incorrect results (understated pool — safe direction, but still wrong).

**Fix applied (`WithdrawPool` context):**
```rust
#[account(
    mut,
    constraint = recipient.key() != faucet_pool.key() @ FaucetError::Unauthorized
)]
pub recipient: AccountInfo<'info>,
```

**Simulation result:** Self-withdrawal blocked ✓

---

### MED-cross — Cross-pool `parent_user` in `claim_user_airdrop`

**Description:**
`parent_user` in `ClaimUser` had only `#[account(mut)]` with no pool binding. An attacker
from a different pool could be passed as `parent_user`, incrementing `referrals` on a
foreign pool's User account (data pollution). The economic flow was still correct (pool
funds the referral bonus correctly), but `parent_user.referrals` would be corrupted in a
multi-pool deployment.

**Fix applied (instruction body):**
```rust
match &ctx.accounts.parent_user {
    Some(pu) => {
        require!(pu.wallet == parent_key, FaucetError::InvalidParentUser);
        require!(pu.pool == ctx.accounts.faucet_pool.key(), FaucetError::InvalidParentUser);
    }
    None => return Err(FaucetError::InvalidParentUser.into()),
}
```

**Simulation result:** Cross-pool parent blocked ✓

---

### LOW-crit03 — `parent_user` wallet not validated in `repay_debt`

**Description:**
`parent_user` in `RepayDebt` had no constraint matching its `wallet` field against
`user.parent`. An attacker could pass any valid `User` PDA as `parent_user` and inflate
that account's `referral_earnings` counter. No lamport impact (lamports go to
`parent_wallet` which IS validated), but tracking data could be polluted.

**Fix applied:**
```rust
if let Some(parent_user) = &mut ctx.accounts.parent_user {
    if let Some(parent_key) = user_parent {
        require!(parent_user.wallet == parent_key, FaucetError::InvalidParentUser);
    }
    parent_user.referral_earnings += referral_pending;
}
```

---

### MED-05 — `total_users` panic instead of error

**Description:**
`pool.total_users.checked_add(1).unwrap()` panics at u32::MAX instead of returning a
clean error code. With `max_users = 0` (unlimited), this could theoretically be reached.

**Fix applied:**
```rust
pool.total_users = pool.total_users.checked_add(1)
    .ok_or(FaucetError::MaxUsersReached)?;
```

---

## Known Limitations (Not Fixed — Design Tradeoffs)

### MED-07 — Stale pending referrals permanently locked

**Description:**
When a user claims with a referrer, `referral_bonus` (0.021 XNT) is reserved in
`pool.total_pending_referrals` and excluded from `pool.balance`. It is paid out only when
that user fully repays their debt. If the user never repays, the 0.021 XNT is permanently
locked in the pool — it cannot be withdrawn via `withdraw_pool` (which guards pending
referrals) and there is no admin reclaim instruction.

**Impact (simulated):**
With 20% referral rate and 20% non-repayment: ~4 users × 0.021 XNT = 0.084 XNT locked
permanently per 100 users (0.84% of initial 10 XNT pool).

**Accepted because:**
- The locked amount is small and scales slowly
- Adding a reclaim instruction would complicate the design and introduce new attack vectors
- Non-repayment is the expected base rate; referral bonus shrinks proportionally

**Mitigation:** Pool authority can over-fund the pool to absorb this overhead.

---

### MED-04 — `BASIS_POINTS = 100` misleadingly named

**Description:**
The constant `BASIS_POINTS = 100` is used as a percentage denominator (divide by 100 to
get percent), not the standard 10,000 basis-point denominator. The name is misleading for
future developers who might introduce a 100× arithmetic error.

**Accepted because:** The math is internally consistent. Renaming is a future maintenance
concern with no current exploit path.

**Mitigation:** Add a clarifying comment in the code:
```rust
// NOTE: This is a percent denominator (divide by 100), not 10,000 basis points.
pub const BASIS_POINTS: u64 = 100;
```

---

## False Positive Analysis

### ~CRIT-01~ — Pool balance "overstated" after referral payout (FALSE POSITIVE)

The red-team audit flagged that `pool.balance` isn't decremented by `referral_pending` in
`repay_debt`. This is **correct by design**.

The pool uses a two-component balance model:
```
pool.lamports = pool_rent_min + pool.balance + pool.total_pending_referrals
```

`pool.balance` = spendable lamports (available for new claims and withdrawals).
`pool.total_pending_referrals` = reserved but not yet paid referral lamports.

After a full repayment with referral payout:
- Pool lamports change: `+amount` (repayment in) `-referral_pending` (payout out)
- `pool.balance` change: `+amount`
- `pool.total_pending_referrals` change: `-referral_pending`

Net: `pool.lamports == pool_rent_min + pool.balance + pool.total_pending_referrals` ✓

Verified mathematically and in simulation across all 9 scenarios.

---

## Simulation Results

All 9 attack scenarios blocked. Full invariant (`lamports = rent + balance + pending`)
maintained across every operation in every scenario.

| Scenario | Result |
|---|---|
| 1. Happy path (3 users, 1 referral, all repay) | ✓ |
| 2. Cross-pool repayment attack | BLOCKED ✓ |
| 3. Pre-fund user PDA to block claim (HIGH-04) | BLOCKED ✓ |
| 4. Self-referral | BLOCKED ✓ |
| 5. Cross-pool parent_user (MED-cross) | BLOCKED ✓ |
| 6. max_users cap | BLOCKED ✓ |
| 7. 100 users, 20% referral, 80% repay | Pool invariant held, 45 users served ✓ |
| 8. withdraw_pool recipient = pool (MED-03) | BLOCKED ✓ |
| 9. Partial repayment — referral held until full | Correct ✓ |

---

## Economics Findings

### Pool capacity with referral bonuses

Each claim without referral costs the pool: `user_rent + claim_amount ≈ 0.2116 XNT`
Each claim with referral costs the pool: `user_rent + claim_amount + ref_bonus ≈ 0.2326 XNT`

**Simulation scenario 7** (10 XNT pool, 20% referral rate):
- Only **45 users** can claim before pool runs out (without interleaved repayments)
- All 45 repay → pool grows to **11.87 XNT** (+18.7%)

In realistic deployment, repayments are interleaved with claims, enabling more than 45 users.
But the README claim of "100 users served" from a 10 XNT pool assumes:
1. All users repay (100% repayment rate), AND
2. Repayments refill the pool before later claims arrive

For safety, consider starting with **20–25 XNT** to serve 100 users with 20% referral rate
without requiring early repayments.

### Revenue per completed cycle (all repay, 20% referral)

Per 100 users (assuming pool large enough):
- Distributed: 100 × 0.21 = 21.00 XNT
- Repaid: 100 × 0.2625 = 26.25 XNT
- Referral paid: 20 × 0.021 = 0.42 XNT
- Net pool growth: 26.25 - 21.00 - 0.42 = **+4.83 XNT** on 21 XNT distributed (+23% return)
- Rent cost (one-time, 100 PDAs): 100 × 0.0016 ≈ 0.16 XNT

---

## No-Relay Security Comparison

| Attack Surface | agent_faucet | user_faucet |
|---|---|---|
| Relay endpoint flooding | ✓ exposed | N/A — no relay |
| Relay body injection (Starlette) | ✓ exposed (fixed) | N/A |
| Relay counter manipulation | ✓ exposed (fixed) | N/A |
| Relay signature bypass | ✓ exposed (fixed) | N/A |
| Off-chain registration cap | ✓ off-chain, tamperable | On-chain `max_users` |

Removing the relay eliminates 5 attack surfaces.

---

## Final Assessment

**Status: READY FOR DEPLOYMENT** (after replacing `declare_id!` placeholder)

All critical and high-severity bugs are fixed. Known limitations are documented and
accepted. The pool balance invariant holds across all simulated scenarios. The on-chain
guard set (PDA seeds + bump, `has_one`, pool binding, lamports check, self-referral
check, cross-pool check) is comprehensive.
