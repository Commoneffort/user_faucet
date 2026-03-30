#!/usr/bin/env python3
"""
User Faucet CLI — claim, repay, init, withdraw
===============================================
Usage:
  python faucet_cli.py init     --wallet ~/.config/solana/id.json [--claim-amount 40000000] [--max-users 0]
  python faucet_cli.py fund     --wallet /path/to/funder.json  --amount <lamports>
  python faucet_cli.py claim    --wallet /path/to/user.json   [--parent <pubkey>]
  python faucet_cli.py repay    --wallet /path/to/user.json   --amount <lamports>
  python faucet_cli.py status   --wallet <pubkey_or_path>
  python faucet_cli.py withdraw --wallet ~/.config/solana/id.json --amount <lamports> [--recipient <pubkey>]
  python faucet_cli.py pool     --wallet <authority_pubkey_or_path>

No relay required. Pool pays User PDA rent via invoke_signed inside claim_user_airdrop.
User wallet must have ~5000 lamports for the transaction fee.

Pool PDA seeds: [b"pool_v2", authority]
User PDA seeds: [b"user",    wallet]
"""

import argparse
import base64
import hashlib
import json
import os
import struct
import sys
import time
import urllib.request

from solders.keypair import Keypair
from solders.pubkey  import Pubkey
from solders.instruction import Instruction, AccountMeta
from solders.message import Message
from solders.hash import Hash
from solders.transaction import Transaction
from solders.system_program import ID as SYSTEM_PROGRAM_ID

# ── Config ────────────────────────────────────────────────────────────────────
# UPDATE after deploy:
PROGRAM_ID = Pubkey.from_string("stskNxdsPZ9ZgPYrfYaxZGT8325naiVKGfyM53oKTr2")
AUTHORITY  = Pubkey.from_string("DtZz8J1VHtVkAUBvKsh5oibb3wVeqn3B3EHR3unXnRkh")
RPC_URL    = "https://rpc.mainnet.x1.xyz"

# ── Helpers ───────────────────────────────────────────────────────────────────

def parse_user(raw: bytes) -> dict:
    """
    Deserialize a User account from raw bytes.

    Layout after 8-byte discriminator:
      wallet(32)  pool(32)  parent Option<Pubkey>(1+[32])
      debt(8)  total_claimed(8)  total_repaid(8)  referrals(4)
      referral_earnings(8)  referral_pending(8)
      has_claimed(1)  promise_acknowledged(1)  registered_at(8)  bump(1)
    Total: 160 bytes
    """
    o = 8        # skip discriminator
    o += 32      # wallet
    o += 32      # pool
    has_par = raw[o]; o += 1
    if has_par:
        parent = Pubkey.from_bytes(raw[o:o+32]); o += 32
    else:
        parent = None
    debt,        = struct.unpack_from("<Q", raw, o); o += 8
    claimed,     = struct.unpack_from("<Q", raw, o); o += 8
    repaid,      = struct.unpack_from("<Q", raw, o); o += 8
    refs,        = struct.unpack_from("<I", raw, o); o += 4
    ref_earn,    = struct.unpack_from("<Q", raw, o); o += 8
    ref_pending, = struct.unpack_from("<Q", raw, o); o += 8
    has_cl       = bool(raw[o]); o += 1
    promise      = bool(raw[o])
    return dict(parent=parent, debt=debt, claimed=claimed, repaid=repaid,
                refs=refs, ref_earn=ref_earn, ref_pending=ref_pending,
                has_claimed=has_cl, promise=promise)

def parse_pool(raw: bytes) -> dict:
    """
    Deserialize a FaucetPool account from raw bytes.

    Layout after 8-byte discriminator:
      authority(32)  multisig Option<Pubkey>(1+[32])
      balance(8)  total_distributed(8)  total_repaid(8)
      total_referral_paid(8)  total_pending_referrals(8)
      claim_amount(8)  revenue_share_percent(8)  referral_bonus_percent(8)
      total_users(4)  max_users(4)  bump(1)
    Total: 146 bytes
    """
    o = 8        # skip discriminator
    o += 32      # authority
    has_ms = raw[o]; o += 1
    if has_ms:
        multisig = Pubkey.from_bytes(raw[o:o+32]); o += 32
    else:
        multisig = None
    balance,          = struct.unpack_from("<Q", raw, o); o += 8
    distributed,      = struct.unpack_from("<Q", raw, o); o += 8
    repaid,           = struct.unpack_from("<Q", raw, o); o += 8
    ref_paid,         = struct.unpack_from("<Q", raw, o); o += 8
    pending_refs,     = struct.unpack_from("<Q", raw, o); o += 8
    claim_amount,     = struct.unpack_from("<Q", raw, o); o += 8
    rev_share_pct,    = struct.unpack_from("<Q", raw, o); o += 8
    ref_bonus_pct,    = struct.unpack_from("<Q", raw, o); o += 8
    total_users,      = struct.unpack_from("<I", raw, o); o += 4
    max_users,        = struct.unpack_from("<I", raw, o)
    return dict(multisig=multisig, balance=balance, distributed=distributed,
                repaid=repaid, ref_paid=ref_paid, pending_refs=pending_refs,
                claim_amount=claim_amount, rev_share_pct=rev_share_pct,
                ref_bonus_pct=ref_bonus_pct, total_users=total_users,
                max_users=max_users)

def parse_amount(value: str) -> int:
    """Accept lamports (integer) or XNT (decimal). E.g. '262500000' or '0.2625'."""
    f = float(value)
    return int(f * 1_000_000_000) if '.' in value else int(f)

def load_keypair(path: str) -> Keypair:
    with open(path) as f:
        data = json.load(f)
    return Keypair.from_bytes(bytes(data))

def disc(name: str) -> bytes:
    """Anchor instruction discriminator: first 8 bytes of SHA256('global:<name>')"""
    return hashlib.sha256(f"global:{name}".encode()).digest()[:8]

def find_pda(seeds: list, program_id: Pubkey) -> tuple:
    return Pubkey.find_program_address(seeds, program_id)

def pool_pda() -> Pubkey:
    pda, _ = find_pda([b"pool_v2", bytes(AUTHORITY)], PROGRAM_ID)
    return pda

def rpc(method: str, params: list) -> dict:
    payload = json.dumps({
        "jsonrpc": "2.0", "id": 1,
        "method": method, "params": params,
    }).encode()
    req = urllib.request.Request(
        RPC_URL, data=payload,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())

def latest_blockhash() -> str:
    resp = rpc("getLatestBlockhash", [{"commitment": "confirmed"}])
    return resp["result"]["value"]["blockhash"]

def send_tx(tx: Transaction) -> str:
    tx_b64 = base64.b64encode(bytes(tx)).decode()
    resp = rpc("sendTransaction", [
        tx_b64,
        {"encoding": "base64", "preflightCommitment": "confirmed"},
    ])
    if "error" in resp:
        print(f"\n[ERROR] {resp['error']}")
        sys.exit(1)
    return resp["result"]

def build_and_send(ix: Instruction, signers: list, fee_payer: Keypair) -> str:
    bh  = Hash.from_string(latest_blockhash())
    msg = Message.new_with_blockhash([ix], fee_payer.pubkey(), bh)
    tx  = Transaction(signers, msg, bh)
    return send_tx(tx)

def fetch_logs(sig: str, retries: int = 6, delay: float = 1.5) -> list:
    for _ in range(retries):
        time.sleep(delay)
        resp = rpc("getTransaction", [sig, {"encoding": "json", "commitment": "confirmed"}])
        result = resp.get("result")
        if result:
            return result.get("meta", {}).get("logMessages", [])
    return []

def print_program_logs(sig: str):
    logs = fetch_logs(sig)
    for line in logs:
        if line.startswith("Program log:"):
            print(line.replace("Program log: ", "  > "))

def get_account_raw(pubkey: Pubkey):
    resp = rpc("getAccountInfo", [str(pubkey), {"encoding": "base64"}])
    val  = resp.get("result", {}).get("value")
    if val is None:
        return None
    return base64.b64decode(val["data"][0])

# ── Instruction builders ──────────────────────────────────────────────────────

def ix_init(authority: Pubkey, claim_amount: int, max_users: int) -> Instruction:
    pool, _ = find_pda([b"pool_v2", bytes(authority)], PROGRAM_ID)
    # initialize(claim_amount: u64, max_users: u32)
    data = disc("initialize") + struct.pack("<QI", claim_amount, max_users)
    return Instruction(
        program_id = PROGRAM_ID,
        data       = data,
        accounts   = [
            AccountMeta(pubkey=authority,         is_signer=True,  is_writable=True),
            AccountMeta(pubkey=pool,              is_signer=False, is_writable=True),
            AccountMeta(pubkey=SYSTEM_PROGRAM_ID, is_signer=False, is_writable=False),
        ],
    )

def ix_fund(funder: Pubkey, amount: int) -> Instruction:
    pool = pool_pda()
    return Instruction(
        program_id = PROGRAM_ID,
        data       = disc("fund_faucet") + struct.pack("<Q", amount),
        accounts   = [
            AccountMeta(pubkey=funder,            is_signer=True,  is_writable=True),
            AccountMeta(pubkey=pool,              is_signer=False, is_writable=True),
            AccountMeta(pubkey=SYSTEM_PROGRAM_ID, is_signer=False, is_writable=False),
        ],
    )

def ix_claim_user_airdrop(wallet: Pubkey, parent: Pubkey | None) -> Instruction:
    """
    Combined register + claim in one instruction.
    Pool creates User PDA and pays rent via invoke_signed inside the program.
    Wallet just needs ~5000 lamports for the tx fee.
    """
    user_pda, _ = find_pda([b"user", bytes(wallet)], PROGRAM_ID)
    pool         = pool_pda()

    if parent is None:
        parent_bytes = b"\x00"
    else:
        parent_bytes = b"\x01" + bytes(parent)

    accounts = [
        AccountMeta(pubkey=wallet,            is_signer=True,  is_writable=True),
        AccountMeta(pubkey=user_pda,          is_signer=False, is_writable=True),
        AccountMeta(pubkey=pool,              is_signer=False, is_writable=True),
    ]

    if parent is not None:
        parent_user_pda, _ = find_pda([b"user", bytes(parent)], PROGRAM_ID)
        accounts.append(AccountMeta(pubkey=parent_user_pda, is_signer=False, is_writable=True))

    accounts.append(AccountMeta(pubkey=SYSTEM_PROGRAM_ID, is_signer=False, is_writable=False))

    return Instruction(
        program_id = PROGRAM_ID,
        data       = disc("claim_user_airdrop") + parent_bytes,
        accounts   = accounts,
    )

def ix_repay(wallet: Pubkey, amount: int, parent: Pubkey | None = None) -> Instruction:
    user_pda, _ = find_pda([b"user", bytes(wallet)], PROGRAM_ID)
    pool         = pool_pda()

    accounts = [
        AccountMeta(pubkey=wallet,    is_signer=True,  is_writable=True),
        AccountMeta(pubkey=user_pda,  is_signer=False, is_writable=True),
        AccountMeta(pubkey=pool,      is_signer=False, is_writable=True),
    ]

    if parent is not None:
        parent_user_pda, _ = find_pda([b"user", bytes(parent)], PROGRAM_ID)
        accounts.append(AccountMeta(pubkey=parent,          is_signer=False, is_writable=True))
        accounts.append(AccountMeta(pubkey=parent_user_pda, is_signer=False, is_writable=True))

    accounts.append(AccountMeta(pubkey=SYSTEM_PROGRAM_ID, is_signer=False, is_writable=False))

    return Instruction(
        program_id = PROGRAM_ID,
        data       = disc("repay_debt") + struct.pack("<Q", amount),
        accounts   = accounts,
    )

def ix_withdraw_pool(authority: Pubkey, recipient: Pubkey, amount: int) -> Instruction:
    pool = pool_pda()
    return Instruction(
        program_id = PROGRAM_ID,
        data       = disc("withdraw_pool") + struct.pack("<Q", amount),
        accounts   = [
            AccountMeta(pubkey=authority,  is_signer=True,  is_writable=True),
            AccountMeta(pubkey=pool,       is_signer=False, is_writable=True),
            AccountMeta(pubkey=recipient,  is_signer=False, is_writable=True),
        ],
    )

# ── Commands ───────────────────────────────────────────────────────────────────

def cmd_init(args):
    auth_kp      = load_keypair(args.wallet)
    auth_pk      = auth_kp.pubkey()
    claim_amount = args.claim_amount
    max_users    = args.max_users
    pool, _      = find_pda([b"pool_v2", bytes(auth_pk)], PROGRAM_ID)

    raw = get_account_raw(pool)
    if raw is not None:
        print(f"[!] Pool already initialized at {pool}")
        return

    print(f"Authority    : {auth_pk}")
    print(f"Pool PDA     : {pool}")
    print(f"Claim amount : {claim_amount} lamports ({claim_amount/1e9:.9f} XNT)")
    print(f"Max users    : {max_users} (0 = unlimited)")

    ix  = ix_init(auth_pk, claim_amount, max_users)
    sig = build_and_send(ix, [auth_kp], auth_kp)
    print(f"\n[OK] Faucet initialized!")
    print(f"Signature : {sig}")
    print(f"Pool PDA  : {pool}")

def cmd_fund(args):
    funder_kp = load_keypair(args.wallet)
    funder_pk = funder_kp.pubkey()
    amount    = parse_amount(args.amount)
    pool      = pool_pda()

    print(f"Funder    : {funder_pk}")
    print(f"Pool PDA  : {pool}")
    print(f"Amount    : {amount} lamports ({amount/1e9:.9f} XNT)")

    ix  = ix_fund(funder_pk, amount)
    sig = build_and_send(ix, [funder_kp], funder_kp)
    print(f"\n[OK] Faucet funded!")
    print(f"Signature : {sig}")

def cmd_claim(args):
    """
    Claim airdrop — combined register + claim in one transaction.
    Pool pays for User PDA rent. User only needs ~5000 lamports for the tx fee.
    """
    user_kp   = load_keypair(args.wallet)
    wallet_pk = user_kp.pubkey()
    parent    = Pubkey.from_string(args.parent) if args.parent else None

    user_pda, _ = find_pda([b"user", bytes(wallet_pk)], PROGRAM_ID)
    pool         = pool_pda()

    print(f"User wallet : {wallet_pk}")
    print(f"User PDA    : {user_pda}")
    print(f"Pool PDA    : {pool}")
    print(f"Parent      : {parent or 'none'}")

    raw = get_account_raw(user_pda)
    if raw is not None:
        print("\n[!] User already registered — airdrop can only be claimed once.")
        sys.exit(1)

    ix  = ix_claim_user_airdrop(wallet_pk, parent)
    sig = build_and_send(ix, [user_kp], user_kp)
    print(f"\n[OK] Airdrop claimed: 0.21 XNT (210,000,000 lamports)")
    print(f"Signature : {sig}")
    print(f"Debt      : 262,500,000 lamports (0.2625 XNT) — repay when able")
    print(f"\n[Promise emitted on-chain]")
    print_program_logs(sig)

def cmd_repay(args):
    user_kp   = load_keypair(args.wallet)
    wallet_pk = user_kp.pubkey()
    amount    = parse_amount(args.amount)

    if amount <= 0:
        print("[!] Amount must be > 0")
        sys.exit(1)

    user_pda, _ = find_pda([b"user", bytes(wallet_pk)], PROGRAM_ID)
    raw = get_account_raw(user_pda)
    if raw is None:
        print("[!] User not registered.")
        sys.exit(1)

    user   = parse_user(raw)
    debt   = user["debt"]
    parent = user["parent"]

    print(f"User wallet      : {wallet_pk}")
    print(f"Pool PDA         : {pool_pda()}")
    print(f"Outstanding debt : {debt} lamports ({debt/1e9:.9f} XNT)")
    print(f"Repaying         : {amount} lamports ({amount/1e9:.9f} XNT)")
    if parent:
        print(f"Parent (referrer): {parent}")

    if amount > debt:
        print(f"\n[!] Amount exceeds debt. Max: {debt} lamports ({debt/1e9:.9f} XNT)")
        sys.exit(1)

    ix  = ix_repay(wallet_pk, amount, parent)
    sig = build_and_send(ix, [user_kp], user_kp)
    print(f"\n[OK] Repayment sent!")
    print(f"Signature : {sig}")
    print_program_logs(sig)

def cmd_status(args):
    try:
        wallet_pk = Pubkey.from_string(args.wallet)
    except Exception:
        wallet_pk = load_keypair(args.wallet).pubkey()

    user_pda, _ = find_pda([b"user", bytes(wallet_pk)], PROGRAM_ID)
    raw = get_account_raw(user_pda)
    if raw is None:
        print(f"User {wallet_pk}: NOT registered")
        return

    a = parse_user(raw)
    print(f"User      : {wallet_pk}")
    print(f"PDA       : {user_pda}")
    print(f"Parent    : {a['parent'] or 'none'}")
    print(f"Claimed   : {a['claimed']/1e9:.9f} XNT  (has_claimed={a['has_claimed']})")
    print(f"Debt      : {a['debt']/1e9:.9f} XNT")
    print(f"Repaid    : {a['repaid']/1e9:.9f} XNT")
    print(f"Referrals : {a['refs']}  (earned {a['ref_earn']/1e9:.9f} XNT)")
    print(f"Ref pend. : {a['ref_pending']/1e9:.9f} XNT (reserved for parent)")
    print(f"Promise   : {'acknowledged' if a['promise'] else 'not yet (claim first)'}")

def cmd_pool(args):
    try:
        auth_pk = Pubkey.from_string(args.wallet)
    except Exception:
        auth_pk = load_keypair(args.wallet).pubkey()

    pool = pool_pda()
    raw  = get_account_raw(pool)
    if raw is None:
        print(f"Pool {pool}: NOT initialized (run `init` first)")
        return

    p = parse_pool(raw)
    phys = p['balance'] + p['pending_refs']
    max_u = p['max_users'] if p['max_users'] > 0 else "unlimited"
    print(f"Pool PDA           : {pool}")
    print(f"Authority          : {auth_pk}")
    print(f"Multisig           : {p['multisig'] or 'none'}")
    print(f"Available balance  : {p['balance']/1e9:.9f} XNT")
    print(f"Pending referrals  : {p['pending_refs']/1e9:.9f} XNT (reserved)")
    print(f"Physical (above rent): {phys/1e9:.9f} XNT")
    print(f"Claim amount       : {p['claim_amount']/1e9:.9f} XNT")
    print(f"Total distributed  : {p['distributed']/1e9:.9f} XNT")
    print(f"Total repaid       : {p['repaid']/1e9:.9f} XNT")
    print(f"Total referral paid: {p['ref_paid']/1e9:.9f} XNT")
    print(f"Total users        : {p['total_users']} / {max_u}")

def cmd_withdraw(args):
    auth_kp   = load_keypair(args.wallet)
    auth_pk   = auth_kp.pubkey()
    amount    = parse_amount(args.amount)
    recipient = Pubkey.from_string(args.recipient) if args.recipient else auth_pk
    pool      = pool_pda()

    print(f"Authority  : {auth_pk}")
    print(f"Pool PDA   : {pool}")
    print(f"Recipient  : {recipient}")
    print(f"Amount     : {amount} lamports ({amount/1e9:.9f} XNT)")

    ix  = ix_withdraw_pool(auth_pk, recipient, amount)
    sig = build_and_send(ix, [auth_kp], auth_kp)
    print(f"\n[OK] Withdrawal sent!")
    print(f"Signature : {sig}")

# ── Entry point ────────────────────────────────────────────────────────────────

def main():
    p = argparse.ArgumentParser(description="User Faucet CLI")
    sub = p.add_subparsers(dest="cmd", required=True)

    i = sub.add_parser("init", help="Initialize faucet pool (authority only)")
    i.add_argument("--wallet", required=True)
    i.add_argument("--claim-amount", type=int, default=40_000_000,
                   help="Lamports per claim (default: 40000000 = 0.04 XNT)")
    i.add_argument("--max-users", type=int, default=0,
                   help="Max users (default: 0 = unlimited)")

    f = sub.add_parser("fund", help="Fund the faucet pool")
    f.add_argument("--wallet", required=True)
    f.add_argument("--amount", required=True)

    c = sub.add_parser("claim", help="Claim airdrop (register + claim in one tx; pool pays PDA rent)")
    c.add_argument("--wallet", required=True)
    c.add_argument("--parent", default=None, help="Referrer pubkey (optional)")

    d = sub.add_parser("repay", help="Repay debt to pool")
    d.add_argument("--wallet", required=True)
    d.add_argument("--amount", required=True)

    s = sub.add_parser("status", help="Show user account state")
    s.add_argument("--wallet", required=True)

    pl = sub.add_parser("pool", help="Show faucet pool state")
    pl.add_argument("--wallet", required=True, help="Authority pubkey or keypair path")

    w = sub.add_parser("withdraw", help="Withdraw from pool (authority only)")
    w.add_argument("--wallet", required=True)
    w.add_argument("--amount", required=True)
    w.add_argument("--recipient", default=None, help="Recipient pubkey (default: authority)")

    args = p.parse_args()
    cmds = {
        "init": cmd_init, "fund": cmd_fund, "claim": cmd_claim,
        "repay": cmd_repay, "status": cmd_status,
        "pool": cmd_pool, "withdraw": cmd_withdraw,
    }
    cmds[args.cmd](args)

if __name__ == "__main__":
    main()
