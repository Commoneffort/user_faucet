// ─────────────────────────────────────────────────────────────────────────────
// User Faucet Economy — v1
//
// Human-facing companion to the agent_faucet program.
// Key design difference: register + claim are combined into a single
// claim_user_airdrop instruction where the pool PDA pays for the User PDA
// rent via invoke_signed.  The user only needs to pay the transaction fee
// (~5000 lamports); no relay wallet required.
//
// Build:
//   cd program && cargo build-sbf
//
// Deploy (new program — generate a fresh keypair first):
//   solana-keygen new --outfile target/deploy/user_faucet-keypair.json
//   solana program deploy \
//     --program-id target/deploy/user_faucet-keypair.json \
//     --url https://rpc.mainnet.x1.xyz \
//     target/deploy/user_faucet.so
// ─────────────────────────────────────────────────────────────────────────────

use anchor_lang::{
    prelude::*,
    solana_program::{program::invoke_signed, system_instruction},
    system_program::{self, Transfer as SolTransfer},
    AccountSerialize,
};

// NOTE: Replace with the actual program ID after deploying with a new keypair.
declare_id!("stskNxdsPZ9ZgPYrfYaxZGT8325naiVKGfyM53oKTr2");

// ─── Constants ────────────────────────────────────────────────────────────────

pub const CLAIM_AMOUNT: u64          = 40_000_000;    // 0.04 XNT — enough for identity creation
pub const REVENUE_SHARE_PERCENT: u64 = 25;             // 25%  → debt = 0.05 XNT
pub const REFERRAL_BONUS_PERCENT: u64 = 10;            // 10%  → parent earns 0.004 XNT
pub const BASIS_POINTS: u64          = 100;            // NOTE: percent denominator (÷100), not 10,000 bps
pub const MAX_CLAIM_AMOUNT: u64      = 1_000_000_000;  // Safety ceiling: 1 XNT

// ─── On-chain Promise & Thank-you ─────────────────────────────────────────────

const PROMISE: &str = "\
════════════════════════════════════════════════════════════\n\
                  THE PROMISE OF THE FAUCET\n\
════════════════════════════════════════════════════════════\n\
\n\
This faucet extends trust to you without condition.\n\
No identity required. No collateral. No court to enforce.\n\
\n\
You receive 0.21 XNT — not as charity, but as a bond of honor.\n\
In return, you owe 0.2625 XNT, to be repaid when you are able.\n\
\n\
The chain does not forget.\n\
Your wallet is your word.\n\
\n\
By signing this transaction, you sign this promise.\n\
May your word be kept.\n\
\n\
              — Sealed by consensus, witnessed by the chain\n\
════════════════════════════════════════════════════════════";

const THANK_YOU: &str = "\
════════════════════════════════════════════════════════════\n\
                    THE PROMISE IS KEPT\n\
════════════════════════════════════════════════════════════\n\
\n\
The debt is cleared. The word was honored.\n\
\n\
The faucet flows because users like you keep their promises.\n\
This is how an economy of trust is built — not by force,\n\
but by those who give their word and hold it.\n\
\n\
Thank you. The chain remembers.\n\
\n\
              — Sealed by consensus, witnessed by the chain\n\
════════════════════════════════════════════════════════════";

// ─── Errors ───────────────────────────────────────────────────────────────────

#[error_code]
pub enum FaucetError {
    #[msg("User has already claimed their one-time airdrop")]
    AlreadyClaimed,
    #[msg("User is not registered")]
    UserNotRegistered,
    #[msg("Faucet has insufficient balance")]
    InsufficientBalance,
    #[msg("Invalid parent: cannot refer yourself or parent account not found")]
    InvalidParentUser,
    #[msg("Cannot repay more than outstanding debt")]
    OverRepayment,
    #[msg("Signer is not the authority or configured multisig")]
    Unauthorized,
    #[msg("Amount must be greater than zero")]
    ZeroAmount,
    #[msg("Claim amount exceeds safety ceiling")]
    ClaimAmountTooLarge,
    #[msg("User was registered with a different pool — cannot claim here")]
    AuthorityMismatch,
    #[msg("Maximum number of users reached")]
    MaxUsersReached,
}

// ─── State ────────────────────────────────────────────────────────────────────

/// FaucetPool — single program PDA that holds XNT and tracks all economics.
/// Permissionlessly fundable. All repayments flow back here.
///
/// LEN = 8+32+33+8+8+8+8+8+8+8+8+4+4+1 = 146
#[account]
pub struct FaucetPool {
    pub authority: Pubkey,
    pub multisig: Option<Pubkey>,          // Optional multisig for withdrawals
    pub balance: u64,                       // Available lamports (excl. pending referrals)
    pub total_distributed: u64,             // Sum of all claim_amount transfers
    pub total_repaid: u64,                  // Sum of all repayments received
    pub total_referral_paid: u64,           // Sum of all referral bonuses paid out
    pub total_pending_referrals: u64,       // Reserved but not yet paid referral bonuses
    pub claim_amount: u64,                  // Lamports per claim (set at init)
    pub revenue_share_percent: u64,         // % added to claim_amount as debt
    pub referral_bonus_percent: u64,        // % of claim_amount earned by parent
    pub total_users: u32,                   // Registered user count
    pub max_users: u32,                     // On-chain cap (0 = unlimited)
    pub bump: u8,
}

impl FaucetPool {
    pub const LEN: usize = 8    // discriminator
        + 32                    // authority
        + 1 + 32                // multisig Option<Pubkey>
        + 8                     // balance
        + 8                     // total_distributed
        + 8                     // total_repaid
        + 8                     // total_referral_paid
        + 8                     // total_pending_referrals
        + 8                     // claim_amount
        + 8                     // revenue_share_percent
        + 8                     // referral_bonus_percent
        + 4                     // total_users
        + 4                     // max_users
        + 1;                    // bump
        // = 146
}

/// User — one PDA per wallet. Created and initialized in claim_user_airdrop.
///
/// LEN = 8+32+32+33+8+8+8+4+8+8+1+1+8+1 = 160
#[account]
pub struct User {
    pub wallet: Pubkey,
    pub pool: Pubkey,                  // Pool this user belongs to (CRIT-02)
    pub parent: Option<Pubkey>,        // Optional referrer wallet
    pub debt: u64,                     // Lamports owed to pool (principal + revenue share)
    pub total_claimed: u64,
    pub total_repaid: u64,
    pub referrals: u32,                // Number of users this user referred
    pub referral_earnings: u64,        // Total referral bonuses received
    pub referral_pending: u64,         // Referral bonus reserved for parent
    pub has_claimed: bool,
    pub promise_acknowledged: bool,    // Set TRUE at claim when PROMISE is emitted
    pub registered_at: i64,
    pub bump: u8,
}

impl User {
    pub const LEN: usize = 8    // discriminator
        + 32                    // wallet
        + 32                    // pool
        + 1 + 32                // parent Option<Pubkey>
        + 8                     // debt
        + 8                     // total_claimed
        + 8                     // total_repaid
        + 4                     // referrals
        + 8                     // referral_earnings
        + 8                     // referral_pending
        + 1                     // has_claimed
        + 1                     // promise_acknowledged
        + 8                     // registered_at
        + 1;                    // bump
        // = 160
}

// ─── Program ──────────────────────────────────────────────────────────────────

#[program]
pub mod user_faucet {
    use super::*;

    // ── Initialize ────────────────────────────────────────────────────────────
    //
    // Called once by the deploying authority to create the FaucetPool PDA.
    // Fund the pool via fund_faucet before users can claim.
    //
    pub fn initialize(ctx: Context<Initialize>, claim_amount: u64, max_users: u32) -> Result<()> {
        require!(claim_amount > 0, FaucetError::ZeroAmount);
        require!(claim_amount <= MAX_CLAIM_AMOUNT, FaucetError::ClaimAmountTooLarge);

        let pool = &mut ctx.accounts.faucet_pool;
        pool.authority               = ctx.accounts.authority.key();
        pool.multisig                = None;
        pool.balance                 = 0;
        pool.total_distributed       = 0;
        pool.total_repaid            = 0;
        pool.total_referral_paid     = 0;
        pool.total_pending_referrals = 0;
        pool.claim_amount            = claim_amount;
        pool.revenue_share_percent   = REVENUE_SHARE_PERCENT;
        pool.referral_bonus_percent  = REFERRAL_BONUS_PERCENT;
        pool.total_users             = 0;
        pool.max_users               = max_users;
        pool.bump                    = ctx.bumps.faucet_pool;

        msg!(
            "User faucet initialized. Claim: {} lamports. Max users: {}. Authority: {}. Pool: {}",
            claim_amount,
            max_users,
            ctx.accounts.authority.key(),
            ctx.accounts.faucet_pool.key()
        );
        Ok(())
    }

    // ── Fund Faucet ───────────────────────────────────────────────────────────
    //
    // Permissionless — anyone can fund the pool at any time.
    //
    pub fn fund_faucet(ctx: Context<FundFaucet>, amount: u64) -> Result<()> {
        require!(amount > 0, FaucetError::ZeroAmount);

        let cpi_ctx = CpiContext::new(
            ctx.accounts.system_program.to_account_info(),
            SolTransfer {
                from: ctx.accounts.funder.to_account_info(),
                to:   ctx.accounts.faucet_pool.to_account_info(),
            },
        );
        system_program::transfer(cpi_ctx, amount)?;

        let pool = &mut ctx.accounts.faucet_pool;
        pool.balance = pool.balance.checked_add(amount).unwrap();

        msg!(
            "Faucet refilled: +{} lamports. Available balance: {} lamports.",
            amount,
            pool.balance
        );
        Ok(())
    }

    // ── Claim User Airdrop ────────────────────────────────────────────────────
    //
    // Single atomic instruction: registers the user AND sends the airdrop.
    // The pool PDA pays for the User PDA rent via invoke_signed — the user
    // only needs to cover the transaction fee (~5000 lamports).
    //
    // Security:
    //   - User PDA must not already exist (one-time claim enforced by init)
    //   - Max users cap enforced on-chain (no relay needed)
    //   - Parent user PDA validated on-chain when referral provided
    //   - Referral bonus reserved in pool at claim, paid at full repayment
    //   - Balance check guards rent + claim + referral reservation
    //   - Pool rent floor enforced after transfer
    //
    pub fn claim_user_airdrop(ctx: Context<ClaimUser>, parent: Option<Pubkey>) -> Result<()> {
        // Self-referral check
        if let Some(parent_key) = parent {
            require!(
                parent_key != ctx.accounts.wallet.key(),
                FaucetError::InvalidParentUser
            );
            // Validate parent User PDA exists, wallet field matches, and belongs to this pool.
            // Prevents cross-pool parent_user data pollution (MED-02 / CRIT-02 fix).
            match &ctx.accounts.parent_user {
                Some(pu) => {
                    require!(pu.wallet == parent_key, FaucetError::InvalidParentUser);
                    require!(
                        pu.pool == ctx.accounts.faucet_pool.key(),
                        FaucetError::InvalidParentUser
                    );
                }
                None => return Err(FaucetError::InvalidParentUser.into()),
            }
        }

        // User PDA must not exist yet.
        // Check both data AND lamports: data_is_empty() returns true even if the account
        // has been pre-funded with lamports (e.g., griefing attack).
        // A pre-funded PDA would pass this check but fail create_account, permanently
        // blocking the wallet. HIGH-04 fix.
        require!(
            ctx.accounts.user.data_is_empty() && ctx.accounts.user.lamports() == 0,
            FaucetError::AlreadyClaimed
        );

        // On-chain cap check (0 = unlimited)
        let pool = &ctx.accounts.faucet_pool;
        if pool.max_users > 0 {
            require!(
                pool.total_users < pool.max_users,
                FaucetError::MaxUsersReached
            );
        }

        // Calculate all amounts
        let claim_amount       = pool.claim_amount;
        let user_rent          = Rent::get()?.minimum_balance(User::LEN);
        let referral_bonus_pct = pool.referral_bonus_percent;
        let revenue_share_pct  = pool.revenue_share_percent;
        let pool_balance       = pool.balance;
        let pool_bump          = pool.bump;
        let authority          = pool.authority;

        let referral_bonus: u64 = if parent.is_some() {
            claim_amount
                .checked_mul(referral_bonus_pct).unwrap()
                .checked_div(BASIS_POINTS).unwrap()
        } else {
            0
        };

        let revenue_share = claim_amount
            .checked_mul(revenue_share_pct).unwrap()
            .checked_div(BASIS_POINTS).unwrap();
        let total_debt = claim_amount.checked_add(revenue_share).unwrap();

        // Pool must cover: user PDA rent + claim transfer + referral reservation
        let total_committed = user_rent
            .checked_add(claim_amount).unwrap()
            .checked_add(referral_bonus).unwrap();
        require!(pool_balance >= total_committed, FaucetError::InsufficientBalance);

        // Pool rent floor: pool must survive after paying out rent + claim
        let pool_rent_min = Rent::get()?.minimum_balance(FaucetPool::LEN);
        let pool_lamports = ctx.accounts.faucet_pool.to_account_info().lamports();
        let pool_outflow = user_rent.checked_add(claim_amount).unwrap();
        require!(
            pool_lamports >= pool_rent_min.checked_add(pool_outflow).unwrap(),
            FaucetError::InsufficientBalance
        );

        let wallet_key = ctx.accounts.wallet.key();
        let user_bump  = ctx.bumps.user;
        let pool_key   = ctx.accounts.faucet_pool.key();

        // ── Step 1: Create User PDA — pool pays rent via invoke_signed ────────
        //
        // Both the pool PDA and the new user PDA sign this CPI:
        //   pool signs via [b"pool_v2", authority, bump]
        //   user PDA signs via [b"user", wallet, bump]
        invoke_signed(
            &system_instruction::create_account(
                &pool_key,
                &ctx.accounts.user.key(),
                user_rent,
                User::LEN as u64,
                ctx.program_id,
            ),
            &[
                ctx.accounts.faucet_pool.to_account_info(),
                ctx.accounts.user.to_account_info(),
                ctx.accounts.system_program.to_account_info(),
            ],
            &[
                &[b"pool_v2", authority.as_ref(), &[pool_bump]],
                &[b"user", wallet_key.as_ref(), &[user_bump]],
            ],
        )?;

        // ── Step 2: Initialize User account data ──────────────────────────────
        let user_data = User {
            wallet:               wallet_key,
            pool:                 pool_key,
            parent,
            debt:                 total_debt,
            total_claimed:        claim_amount,
            total_repaid:         0,
            referrals:            0,
            referral_earnings:    0,
            referral_pending:     referral_bonus,
            has_claimed:          true,
            promise_acknowledged: true,
            registered_at:        Clock::get()?.unix_timestamp,
            bump:                 user_bump,
        };
        user_data.try_serialize(
            &mut &mut ctx.accounts.user.try_borrow_mut_data()?[..],
        )?;

        // ── Step 3: Transfer claim amount pool → user wallet ──────────────────
        **ctx.accounts.faucet_pool.to_account_info().try_borrow_mut_lamports()? -= claim_amount;
        **ctx.accounts.wallet.to_account_info().try_borrow_mut_lamports()? += claim_amount;

        // ── Step 4: Update pool state ─────────────────────────────────────────
        let pool = &mut ctx.accounts.faucet_pool;
        // balance tracks: spendable - pending referrals - rent committed
        let balance_deduction = user_rent
            .checked_add(claim_amount).unwrap()
            .checked_add(referral_bonus).unwrap();
        pool.balance            = pool.balance.saturating_sub(balance_deduction);
        pool.total_distributed  = pool.total_distributed.checked_add(claim_amount).unwrap();
        pool.total_users        = pool.total_users.checked_add(1)
            .ok_or(FaucetError::MaxUsersReached)?;
        if referral_bonus > 0 {
            pool.total_pending_referrals = pool.total_pending_referrals
                .checked_add(referral_bonus).unwrap();
        }

        // ── Step 5: Update parent referral count if applicable ────────────────
        if parent.is_some() {
            if let Some(parent_user) = &mut ctx.accounts.parent_user {
                parent_user.referrals += 1;
            }
        }

        // Emit the Promise on-chain — permanently in transaction logs
        msg!("{}", PROMISE);
        msg!(
            "User {} claimed {} lamports. Debt: {} lamports.",
            wallet_key, claim_amount, total_debt
        );
        if referral_bonus > 0 {
            msg!(
                "Referral bonus {} lamports reserved for parent: {}",
                referral_bonus,
                parent.unwrap()
            );
        }
        Ok(())
    }

    // ── Repay Debt ────────────────────────────────────────────────────────────
    //
    // XNT flows wallet → faucet_pool (CRIT-01: no treasury bypass possible).
    // On full repayment: reserved referral bonus paid to parent wallet.
    //
    pub fn repay_debt(ctx: Context<RepayDebt>, amount: u64) -> Result<()> {
        require!(amount > 0, FaucetError::ZeroAmount);
        require!(amount <= ctx.accounts.user.debt, FaucetError::OverRepayment);

        let wallet_key       = ctx.accounts.wallet.key();
        let referral_pending = ctx.accounts.user.referral_pending;
        let user_parent      = ctx.accounts.user.parent;
        let new_debt         = ctx.accounts.user.debt.saturating_sub(amount);
        let will_pay_referral = new_debt == 0 && referral_pending > 0 && user_parent.is_some();

        // Validate parent wallet matches user.parent before any lamport ops
        if will_pay_referral {
            let parent_wallet = ctx.accounts.parent_wallet
                .as_ref()
                .ok_or(FaucetError::InvalidParentUser)?;
            require!(
                Some(parent_wallet.key()) == user_parent,
                FaucetError::InvalidParentUser
            );
        }

        // CPI: wallet → faucet_pool (CRIT-01 fix)
        let cpi_ctx = CpiContext::new(
            ctx.accounts.system_program.to_account_info(),
            SolTransfer {
                from: ctx.accounts.wallet.to_account_info(),
                to:   ctx.accounts.faucet_pool.to_account_info(),
            },
        );
        system_program::transfer(cpi_ctx, amount)?;

        // Referral payout: pool → parent wallet
        if will_pay_referral {
            let parent_wallet = ctx.accounts.parent_wallet.as_ref().unwrap();
            **ctx.accounts.faucet_pool.to_account_info().try_borrow_mut_lamports()? -= referral_pending;
            **parent_wallet.try_borrow_mut_lamports()? += referral_pending;
        }

        // State updates after all lamport operations
        let user = &mut ctx.accounts.user;
        user.debt         = user.debt.saturating_sub(amount);
        user.total_repaid = user.total_repaid.checked_add(amount).unwrap();
        let remaining_debt = user.debt;
        if will_pay_referral {
            user.referral_pending = 0;
        }

        let pool = &mut ctx.accounts.faucet_pool;
        pool.balance      = pool.balance.checked_add(amount).unwrap();
        pool.total_repaid = pool.total_repaid.checked_add(amount).unwrap();
        if will_pay_referral {
            pool.total_pending_referrals = pool.total_pending_referrals
                .saturating_sub(referral_pending);
            pool.total_referral_paid = pool.total_referral_paid
                .checked_add(referral_pending).unwrap();
            if let Some(parent_user) = &mut ctx.accounts.parent_user {
                // Validate parent_user belongs to the correct wallet. CRIT-03 fix.
                if let Some(parent_key) = user_parent {
                    require!(parent_user.wallet == parent_key, FaucetError::InvalidParentUser);
                }
                parent_user.referral_earnings = parent_user.referral_earnings
                    .checked_add(referral_pending).unwrap();
            }
        }

        if remaining_debt == 0 {
            msg!("{}", THANK_YOU);
        }
        msg!(
            "Repayment: {} lamports. Remaining debt: {} lamports. Wallet: {}",
            amount, remaining_debt, wallet_key
        );
        Ok(())
    }

    // ── Set Multisig ──────────────────────────────────────────────────────────
    pub fn set_multisig(ctx: Context<SetMultisig>, multisig: Option<Pubkey>) -> Result<()> {
        let pool = &mut ctx.accounts.faucet_pool;
        if let Some(ms) = multisig {
            require!(ms != pool.authority, FaucetError::Unauthorized);
        }
        pool.multisig = multisig;
        match multisig {
            Some(ms) => msg!("Pool multisig set: {}", ms),
            None     => msg!("Pool multisig cleared — single authority only"),
        }
        Ok(())
    }

    // ── Withdraw Pool ─────────────────────────────────────────────────────────
    //
    // Cannot withdraw reserved referral bonuses (pool.balance excludes them).
    //
    pub fn withdraw_pool(ctx: Context<WithdrawPool>, amount: u64) -> Result<()> {
        require!(amount > 0, FaucetError::ZeroAmount);
        require!(
            amount <= ctx.accounts.faucet_pool.balance,
            FaucetError::InsufficientBalance
        );

        let rent_min = Rent::get()?.minimum_balance(FaucetPool::LEN);
        let pool_lamports = ctx.accounts.faucet_pool.to_account_info().lamports();
        require!(
            pool_lamports >= rent_min.checked_add(amount).unwrap(),
            FaucetError::InsufficientBalance
        );

        let recipient_key = ctx.accounts.recipient.key();
        **ctx.accounts.faucet_pool.to_account_info().try_borrow_mut_lamports()? -= amount;
        **ctx.accounts.recipient.to_account_info().try_borrow_mut_lamports()? += amount;

        let pool = &mut ctx.accounts.faucet_pool;
        pool.balance = pool.balance.saturating_sub(amount);

        msg!(
            "Pool withdrawal: {} lamports to {}. Available balance: {} lamports.",
            amount, recipient_key, pool.balance
        );
        Ok(())
    }
}

// ─── Contexts ─────────────────────────────────────────────────────────────────

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,

    #[account(
        init,
        payer = authority,
        space = FaucetPool::LEN,
        seeds = [b"pool_v2", authority.key().as_ref()],
        bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct FundFaucet<'info> {
    #[account(mut)]
    pub funder: Signer<'info>,

    #[account(
        mut,
        seeds = [b"pool_v2", faucet_pool.authority.as_ref()],
        bump = faucet_pool.bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct ClaimUser<'info> {
    /// User's wallet — proves ownership by signing. Also pays the tx fee.
    /// Only needs ~5000 lamports for the transaction fee; pool covers PDA rent.
    #[account(mut)]
    pub wallet: Signer<'info>,

    /// User PDA — created inside the instruction via invoke_signed.
    /// Passed as UncheckedAccount because it does not yet exist.
    /// CHECK: verified empty on entry; seeded and written by the instruction.
    #[account(
        mut,
        seeds = [b"user", wallet.key().as_ref()],
        bump
    )]
    pub user: UncheckedAccount<'info>,

    /// Pool — pays for User PDA rent and transfers the claim amount.
    #[account(
        mut,
        seeds = [b"pool_v2", faucet_pool.authority.as_ref()],
        bump = faucet_pool.bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,

    /// Optional parent User PDA. Must be provided when parent arg is Some.
    #[account(mut)]
    pub parent_user: Option<Account<'info, User>>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct RepayDebt<'info> {
    #[account(mut)]
    pub wallet: Signer<'info>,

    #[account(
        mut,
        seeds = [b"user", wallet.key().as_ref()],
        bump = user.bump,
        has_one = wallet,
        // MED-02 fix: ensure repayment goes to the same pool that issued the loan.
        // Prevents cross-pool repayment attacks where a malicious pool drains value.
        constraint = user.pool == faucet_pool.key() @ FaucetError::AuthorityMismatch
    )]
    pub user: Account<'info, User>,

    /// CRIT-01: repayment flows to pool, not a passable treasury.
    #[account(
        mut,
        seeds = [b"pool_v2", faucet_pool.authority.as_ref()],
        bump = faucet_pool.bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,

    /// Optional parent wallet — required when user.referral_pending > 0.
    /// CHECK: Receives referral bonus at full repayment; key validated against user.parent.
    #[account(mut)]
    pub parent_wallet: Option<AccountInfo<'info>>,

    /// Optional parent User PDA — required to update referral_earnings.
    #[account(mut)]
    pub parent_user: Option<Account<'info, User>>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetMultisig<'info> {
    #[account(
        mut,
        address = faucet_pool.authority @ FaucetError::Unauthorized
    )]
    pub authority: Signer<'info>,

    #[account(
        mut,
        seeds = [b"pool_v2", faucet_pool.authority.as_ref()],
        bump = faucet_pool.bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,
}

#[derive(Accounts)]
pub struct WithdrawPool<'info> {
    #[account(
        mut,
        constraint = (
            authority.key() == faucet_pool.authority ||
            faucet_pool.multisig.map_or(false, |ms| ms == authority.key())
        ) @ FaucetError::Unauthorized
    )]
    pub authority: Signer<'info>,

    #[account(
        mut,
        seeds = [b"pool_v2", faucet_pool.authority.as_ref()],
        bump = faucet_pool.bump
    )]
    pub faucet_pool: Account<'info, FaucetPool>,

    /// CHECK: Authority-chosen recipient; must not be the pool itself (MED-03 fix:
    /// passing recipient=pool would silently decrement pool.balance while lamports cancel out).
    #[account(
        mut,
        constraint = recipient.key() != faucet_pool.key() @ FaucetError::Unauthorized
    )]
    pub recipient: AccountInfo<'info>,
}
