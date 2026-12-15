# TRI receiving addresses in Python

This optional adapter supplies a mainnet Triangles network definition to
[python-hdwallet](https://github.com/hdwallet-io/python-hdwallet/tree/v3.7.1).
Pass the class directly to the library. It does not register a global coin,
contact a node, check balances, verify payments or sign transactions.

From this directory in a fresh virtual environment, run the offline checks
after installing the dependency.

```sh
python -m pip install hdwallet==3.7.1
python -m unittest -v
```

## Convert a public key to a receiving address

This compressed public key comes from a published BIP39 test vector. Anyone
can derive its private key. Never send funds to this address.

```python
from hdwallet import HDWallet
from triangles import Triangles

public_key = "03a6212cad0d8dd17792309c23668ba37aceaf38bbe7e4e6f67e0f4dfeb18579a1"
wallet = HDWallet(cryptocurrency=Triangles).from_public_key(public_key=public_key)
assert wallet.address() == "TWrw4PfBWQkanfBfEVrAhLkhjyJaMQLNE6"
```

## Compatibility

The adapter targets compressed P2PKH receiving addresses. Address and WIF
prefixes follow [triangles_v5 base58.h](https://github.com/SamiAhmed7777/triangles_v5/blob/671fea4967d8eae693461a0a8014b778411ce821/src/base58.h).
The standard BIP32 version bytes are a serialization convention. This test
does not establish extended key import support in TRI7.

Current wallets use `m/44'/2223'/0'/0/i` as defined in [seed.rs](../../src/seed.rs).
The tests also select `2222` explicitly for older TRI fixtures. They check
indices 0 and 1 with an empty passphrase and index 2 with the public test
passphrase on each path against [TRI7 wallet tests](../../src/wallet.rs).
There is no automatic path detection. Keep real recovery phrases out of
these examples and tests.
