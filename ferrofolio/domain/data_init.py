from dataclasses import dataclass

from domain.user import User


class AlreadyUnlockedError(Exception):
    pass


class DecryptionError(Exception):
    pass


class DataEncryptedError(Exception):
    pass


class MigrationError(Exception):
    pass


class MigrationAheadOfTime(MigrationError):
    pass


@dataclass
class DatasourceInitParams:
    user: User
    password: str

    @staticmethod
    def build(user: User, password: str) -> "DatasourceInitParams":
        return DatasourceInitParams(user=user, password=password)
