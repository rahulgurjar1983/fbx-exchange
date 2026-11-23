import argparse
import base64
import hashlib
import hmac
import json
import os
import sys
import tempfile
import urllib.parse

DATE = "11111111"
SERVICE = "ses"
TERMINAL = "aws4_request"
MESSAGE = "SendRawEmail"
VERSION = 0x04
PORT = 587


def chain(secret, region):
    steps, key = [], ("AWS4" + secret).encode()
    for message in (DATE, region, SERVICE, TERMINAL, MESSAGE):
        key = hmac.new(key, message.encode(), hashlib.sha256).digest()
        steps.append(key)
    return steps


def password(secret, region):
    return base64.b64encode(bytes([VERSION]) + chain(secret, region)[-1]).decode()


def private_write(path, text):
    directory = os.path.dirname(os.path.abspath(path))
    fd, staged = tempfile.mkstemp(dir=directory, prefix=".ses-smtp.")
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(text)
        os.replace(staged, path)
    except BaseException:
        os.unlink(staged)
        raise


def main():
    parser = argparse.ArgumentParser(description="Write Kratos's SES SMTP file from create-access-key output on stdin.")
    parser.add_argument("out")
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--region", default="us-east-1")
    args = parser.parse_args()
    try:
        key = json.load(sys.stdin)["AccessKey"]
        key_id, secret = key["AccessKeyId"], key["SecretAccessKey"]
    except (ValueError, KeyError, TypeError):
        sys.exit("ses-smtp-password: stdin is not aws iam create-access-key output")
    if not (key_id.startswith("AKIA") and len(key_id) == 20 and len(secret) == 40):
        sys.exit("ses-smtp-password: the access key is not a long-term IAM user key")
    user = urllib.parse.quote(key_id, safe="")
    word = urllib.parse.quote(password(secret, args.region), safe="")
    uri = f"smtp://{user}:{word}@email-smtp.{args.region}.amazonaws.com:{PORT}/"
    private_write(args.sha256, hashlib.sha256(secret.encode()).hexdigest() + "\n")
    private_write(args.out, f"courier:\n  smtp:\n    connection_uri: {uri}\n")
    print("written")


if __name__ == "__main__":
    main()
