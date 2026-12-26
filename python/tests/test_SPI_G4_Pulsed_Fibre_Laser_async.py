import asyncio
from unittest.mock import Mock

from spi_g4_pulsed_laser.SPI_G4_Pulsed_Fibre_Laser_async import AsyncPulsedLaser


def test_laser_created_outside_event_loop_can_be_awaited():
    # The loop used to be captured in __init__, so awaiting a method from
    # asyncio.run() failed with "attached to a different loop"
    laser = AsyncPulsedLaser()
    laser._laser.get_prf = Mock(return_value='50000')

    assert asyncio.run(laser.get_prf()) == '50000'
    assert asyncio.run(laser.get_prf()) == '50000'
