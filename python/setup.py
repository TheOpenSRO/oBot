"""Builds the obot package.

The client's message and call classes are not kept in the repository: they
are compiled from the API's schema, crates/obot-api/proto, when the package
is built. Code compiled from a schema works only with libraries at least as
new as the compiler that made it, so the built package asks for the
versions it was built with or newer.

Build from a checkout of the oBot repository: the schema is read from
there.
"""

import pathlib
from importlib import metadata

from setuptools import setup
from setuptools.command.build_py import build_py

HERE = pathlib.Path(__file__).resolve().parent
PROTO_ROOT = HERE.parent / "crates" / "obot-api" / "proto"
SCHEMA = "obot/v1/bot.proto"


class BuildWithClient(build_py):
    """Copies the package's own files, then compiles the schema beside them."""

    def run(self):
        super().run()
        from grpc_tools import protoc

        if not (PROTO_ROOT / SCHEMA).is_file():
            raise SystemExit(
                f"the API's schema is not at {PROTO_ROOT / SCHEMA}: "
                "build this package from a checkout of the oBot repository"
            )
        out = pathlib.Path(self.build_lib).resolve()
        status = protoc.main(
            [
                "protoc",
                f"-I{PROTO_ROOT}",
                f"--python_out={out}",
                f"--grpc_python_out={out}",
                SCHEMA,
            ]
        )
        if status != 0:
            raise SystemExit("the API's schema could not be compiled")


setup(
    cmdclass={"build_py": BuildWithClient},
    install_requires=[
        f"grpcio>={metadata.version('grpcio')}",
        f"protobuf>={metadata.version('protobuf')}",
    ],
)
