import abc

from domain.settings import PartialSettings, Settings, SettingsSection


class ConfigPort(metaclass=abc.ABCMeta):
    @abc.abstractmethod
    async def load(self) -> Settings:
        raise NotImplementedError

    @abc.abstractmethod
    async def load_sections(self, sections: set[SettingsSection]) -> PartialSettings:
        raise NotImplementedError

    @abc.abstractmethod
    async def save(self, new_config: Settings | PartialSettings) -> None:
        raise NotImplementedError
