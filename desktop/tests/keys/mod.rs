//! Key files other programs made, all encrypted with the same passphrase. They
//! were made for these tests and open nothing.

// Every test file uses a part of this.
#![allow(dead_code)]

pub const PASSPHRASE: &str = "synthetic-phrase";

/// The public half of the RSA key.
pub const RSA_PUBLIC: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQDAZI9upwjzbVzH4BN5on+sQ6WNmxieq8kVS5Rmv9Oohx7nGLKNifSQXJOwRe6yvajzgLXIlGatIkep233T3QvtOl8KFal9w/WxB40CU5TtktZzruwJNbvPxpkTlHboxrYUOQbmPwV9TbXWin09PNtCLzwi7bDaWLtexdTsNArpfq9u3YRo1rmLcXcR864H5XQU27vWiL2Yj6ZS/iAdYuyvmAUgGrafTvx65FGjs+4tgBgTIxBjRnX+W0ccnvhn5LiwGTwfStyqkNFZYswg40f9Mt3/5CnvGvdjLiOChlaqtGOoFumRMtC6j3T3Eyc2NPxTJPTbK7IYAAa5t96FZ9tL";

/// `openssl rsa -traditional -aes128`, which is what `ssh-keygen` made for years.
pub const RSA_PEM: &str = "\
-----BEGIN RSA PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: AES-128-CBC,F1C7162CCB348AEA33B4D52CB762B78F

4/cpBIDhjRD/nETFKUPUdN05gjqIJ0Ur8qnmnlNNh/17HfGSRd97q4IzAPzyhQDx
KYdMHnsX22CalTT4F0qMESu3S57b8AHuGFG3YyAcKKbZA6sHy+emracuqwi5W92Y
fSPmBiHSpxoD6P9HqkFvxmxRoR1WtlO3aGg0Zv2TpvUw783dv2IAioyCHc/r4I5y
LAEKsVlc5ymnm42cY5qzWE50b8csJ7eNUMzppmGDW7qeReEWTP39BOcnn//YyVUT
WC9IrL5IbNxpRqseI5lf1j4wWsemlg33+0cbSTe9wglm9Qgmex1qBB3D+ugrWCDt
i+uXs+YUL2yuGxp3rAHIG+AKAod32GgPUligIX5taaBavx2wuDri8Opg42ZEb0n+
6NLVXLPbBrU2m0K1wJ+7eoz66lo0arbLiFITSeQBjIz9ZTXUf+cJxRBtHtE5j7Ex
EODLyQiNK1+svaunkUJ3iixRDxRxQsCojz/dnfywfJJRRkRmcDqYA3jvaFRRmLYs
Avdpp5XU+R2iyTz+RqsLR6hrT07PbwBFvaTaI8o9Kq7cBOL6PbgXtEBoJfjbwUzb
1eEJxgcZ7IfZYee/8JQLiujM6EA8BjgHFMb2jQUALtSbhKOo9DLR2Mez9Kn5ueca
PzM5UkYjY1dAc8B9SkdfQnfREyjaDuPlrIARPXJEdnd5sWuYLYlSL7/omEGicyk7
gbYZIULUvXOSuXFuiP4BmTdlTjEj8czZN2Onix5/vJjPpVS2xyLOqujTtZ+nnqhV
HbJ26E+5FMn8Aij1pwOlZZ5+8a7XCtwGpax5mL+Q6UpXMZhQFXrN92XP1H8HVl15
1CeKFxmIL5p/pWFhfRRUAAJLp/42MYHGBuFTg4U0k/R/GAk12iaehUhFt6bKjpAw
bkzPXhu9b2i4f3KB6OaeaNVg3aCoNpkM1pz7v748dcbYpn/+MrJg16NQKFQf7cOR
S8GRkCahWyclwGKPOk/K3vsYgFyXGihgmnxnNqimFdfnwJWSmVRPv6It7/audTgD
N/isXgOez6GfUymr4eFVNK2pp9uFQeYwvQj1i1+8I6iCYMjTEx4Gnas/Y6fvHFzm
x+v51MCOEcgB1FUgPlkFz3Q31bQ6naMRc2Y+xlZ2k9IvlIX6VR0rzwIj0Eh2fzpO
sEv18cnxJF+CrQacfEW6yfjBIc7qdWyrSICWjJe2j4Vam/O8aOp8UKcL9jHefCeq
zbyDg5HoKFA9F5bxZVquGgKFdnn2u/dkJZzMkdyklDhrPaFMLdEsFL/vo0atMRBH
0MdExkKYpJPDA9xUy6DAiKG8gCtS9c16ILgSDTAe6ypspt6s8Q8v2CsiM2YlU+XL
62yE+17xb92xVq8FMdCqUvusqpva18wViMKCi1B0ZPBw3/7HZ5Klhtkib0nNjF4o
g/1GlhU5MBC+dkFe4l52l0ZNTrbv1wH0Pmm2YeqX7I7zTs+WW3oRE1KGYZOEKLbQ
7IXRpfSz4Td9aT7K497vULMMaz2AQaGPb5gyD7OKAvOHtJU2kIA86+ELeKdj5HkD
Oul3y30r9Xug1kk05Dqvm2sWgAkyvjT1TQUn3JGvB7w2cs4FXujPwg5NeCe2MDCc
-----END RSA PRIVATE KEY-----
";

/// The public half of all keys below.
pub const ED25519_PUBLIC: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN2Q4h4JDMAcUqkIgJLyqWPljE0kvzYcQyfYEvAA3EbQ";

/// `openssl pkcs8 -topk8 -v2 aes-256-cbc`
pub const PKCS8_AES: &str = "\
-----BEGIN ENCRYPTED PRIVATE KEY-----
MIGjMF8GCSqGSIb3DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBB7ILS47NT/IHdelKUq
iENvAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQQkLawkT625wSBS/3
aTrKUwRAXZWT6ne8PmyGMn6K4dn7/4Imn5gIt+F38fXRKTL5s/dSqiNfzKKao1VZ
Mq6W6ManhFdequ0bAFJQxDXtJv+0WQ==
-----END ENCRYPTED PRIVATE KEY-----
";

/// `openssl pkcs8 -topk8 -v2 des3`
pub const PKCS8_3DES: &str = "\
-----BEGIN ENCRYPTED PRIVATE KEY-----
MIGSMFYGCSqGSIb3DQEFDTBJMDEGCSqGSIb3DQEFDDAkBBAujivbni+Fjm39DvsF
pp52AgIIADAMBggqhkiG9w0CCQUAMBQGCCqGSIb3DQMHBAhsbbJaVuPz8wQ4Rwqc
+t39x7QunretRT+QDAnJQMurKaCRTWUDUMHe9mTiDyhM5n9u9kBB/723yZ6Jnhly
znGuy5k=
-----END ENCRYPTED PRIVATE KEY-----
";

/// `openssl pkcs8 -topk8 -v1 PBE-SHA1-3DES`
pub const PKCS8_OLD_3DES: &str = "\
-----BEGIN ENCRYPTED PRIVATE KEY-----
MFgwHAYKKoZIhvcNAQwBAzAOBAixwn5fCHRAxAICCAAEOKbCwmDcSOJnujuswfd/
N6Xm6BLgDox5lCulYG/4pcpFkr6JEiZUIBLtcPVBINeHBJgc8mQ0x0VU
-----END ENCRYPTED PRIVATE KEY-----
";

/// What PuTTYgen saves.
pub const PUTTY: &str = "\
PuTTY-User-Key-File-3: ssh-ed25519
Encryption: aes256-cbc
Comment: made for a test
Public-Lines: 2
AAAAC3NzaC1lZDI1NTE5AAAAIN2Q4h4JDMAcUqkIgJLyqWPljE0kvzYcQyfYEvAA
3EbQ
Key-Derivation: Argon2id
Argon2-Memory: 256
Argon2-Passes: 1
Argon2-Parallelism: 1
Argon2-Salt: 000102030405060708090a0b0c0d0e0f
Private-Lines: 1
lqKFZ9Owbk2+KEIMJ6pnqHC+WWRIDvJMBjGpVFyHLHdYVJ+IkK6nwGgRdChrrA7i
Private-MAC: 0398fe7ab6c58286f4ff2c69bd1906784019f789945534cfaa9b91d9e0f89fb5
";
